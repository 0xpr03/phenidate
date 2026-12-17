//! System or per-process audio capture via Core Audio process taps (macOS 14.2+).
//!
//! A tap is attached to a private aggregate device; its IO proc downmixes to mono
//! and pushes into a lock-free ring buffer that the analysis thread drains.

use std::ffi::{CStr, c_void};
use std::mem::size_of;
use std::ptr::{NonNull, null};

use anyhow::{Context, Result, bail};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};

pub use rtrb::Consumer;

#[derive(Debug, Clone)]
pub enum Source {
    /// Everything the system plays.
    System,
    /// Only processes whose bundle id starts with one of these prefixes.
    BundlePrefixes(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct AudioProcess {
    pub object_id: AudioObjectID,
    pub pid: i32,
    pub bundle_id: String,
    pub running_output: bool,
}

pub struct Capture {
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    state: *mut IoState,
    processes: Vec<AudioObjectID>,
    pub sample_rate: f64,
    pub channels: u32,
}

// The raw `state` pointer is only touched by the Core Audio IO thread while running
// and reclaimed in Drop after the device is stopped.
unsafe impl Send for Capture {}

struct IoState {
    producer: rtrb::Producer<f32>,
    dropped: u64,
}

fn addr(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn check(status: i32, what: &str) -> Result<()> {
    if status != 0 {
        let fourcc = status.to_be_bytes();
        let printable = fourcc.iter().all(|b| b.is_ascii_graphic());
        if printable {
            bail!(
                "{what} failed: OSStatus {status} ('{}')",
                String::from_utf8_lossy(&fourcc)
            );
        }
        bail!("{what} failed: OSStatus {status}");
    }
    Ok(())
}

unsafe fn get_property<T: Copy>(object: AudioObjectID, selector: u32, what: &str) -> Result<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut size = size_of::<T>() as u32;
    let address = addr(selector);
    // SAFETY: caller guarantees `T` matches the property's data layout.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(value.as_mut_ptr().cast()),
        )
    };
    check(status, what)?;
    Ok(unsafe { value.assume_init() })
}

unsafe fn get_property_vec<T: Copy + Default>(
    object: AudioObjectID,
    selector: u32,
    what: &str,
) -> Result<Vec<T>> {
    let address = addr(selector);
    let mut size = 0u32;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
        )
    };
    check(status, what)?;
    let mut out = vec![T::default(); size as usize / size_of::<T>()];
    if out.is_empty() {
        return Ok(out);
    }
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(out.as_mut_ptr().cast()),
        )
    };
    check(status, what)?;
    out.truncate(size as usize / size_of::<T>());
    Ok(out)
}

unsafe fn get_string(object: AudioObjectID, selector: u32, what: &str) -> Result<String> {
    let raw: *const CFString = unsafe { get_property(object, selector, what)? };
    let Some(raw) = NonNull::new(raw as *mut CFString) else {
        return Ok(String::new());
    };
    // SAFETY: Core Audio returns CFStrings following the Create rule.
    let s = unsafe { CFRetained::from_raw(raw) };
    Ok(s.to_string())
}

/// Process objects a `BundlePrefixes` source matches right now, sorted.
pub fn matching_processes(prefixes: &[String]) -> Result<Vec<AudioObjectID>> {
    let mut ids: Vec<AudioObjectID> = list_audio_processes()?
        .into_iter()
        .filter(|p| prefixes.iter().any(|pre| p.bundle_id.starts_with(pre)))
        .map(|p| p.object_id)
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

pub fn list_audio_processes() -> Result<Vec<AudioProcess>> {
    unsafe {
        let ids: Vec<AudioObjectID> = get_property_vec(
            kAudioObjectSystemObject as AudioObjectID,
            kAudioHardwarePropertyProcessObjectList,
            "process object list",
        )?;
        let mut out = Vec::with_capacity(ids.len());
        for object_id in ids {
            let pid: i32 = get_property(object_id, kAudioProcessPropertyPID, "process pid")?;
            let bundle_id = get_string(object_id, kAudioProcessPropertyBundleID, "bundle id")
                .unwrap_or_default();
            let running: u32 = get_property(
                object_id,
                kAudioProcessPropertyIsRunningOutput,
                "is running output",
            )
            .unwrap_or(0);
            out.push(AudioProcess {
                object_id,
                pid,
                bundle_id,
                running_output: running != 0,
            });
        }
        Ok(out)
    }
}

fn ns_key(key: &CStr) -> Retained<NSString> {
    NSString::from_str(key.to_str().expect("core audio keys are ascii"))
}

fn dict(entries: &[(&CStr, &AnyObject)]) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = entries.iter().map(|(k, _)| ns_key(k)).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<&AnyObject> = entries.iter().map(|(_, v)| *v).collect();
    NSDictionary::from_slices(&key_refs, &values)
}

impl Capture {
    /// Starts capturing. `ring_seconds` sizes the buffer between the IO thread and the consumer.
    pub fn start(source: &Source, ring_seconds: f64) -> Result<(Self, Consumer<f32>)> {
        unsafe { Self::start_inner(source, ring_seconds) }
    }

    unsafe fn start_inner(source: &Source, ring_seconds: f64) -> Result<(Self, Consumer<f32>)> {
        let mut processes = Vec::new();
        let description = match source {
            Source::System => {
                let empty: Retained<NSArray<NSNumber>> = NSArray::new();
                unsafe {
                    CATapDescription::initStereoGlobalTapButExcludeProcesses(
                        CATapDescription::alloc(),
                        &empty,
                    )
                }
            }
            Source::BundlePrefixes(prefixes) => {
                processes = matching_processes(prefixes)?;
                if processes.is_empty() {
                    bail!("no audio process matches {prefixes:?}");
                }
                let ids: Vec<Retained<NSNumber>> =
                    processes.iter().map(|&id| NSNumber::new_u32(id)).collect();
                let array = NSArray::from_retained_slice(&ids);
                unsafe {
                    CATapDescription::initStereoMixdownOfProcesses(
                        CATapDescription::alloc(),
                        &array,
                    )
                }
            }
        };
        let tap_uuid = NSUUID::UUID();
        unsafe {
            description.setUUID(&tap_uuid);
            description.setName(&NSString::from_str("phenidate"));
            description.setPrivate(true);
            description.setMuteBehavior(CATapMuteBehavior::Unmuted);
        }

        let mut tap_id: AudioObjectID = 0;
        check(
            unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut tap_id) },
            "AudioHardwareCreateProcessTap",
        )?;
        let mut capture = Capture {
            tap_id,
            aggregate_id: 0,
            io_proc: None,
            state: std::ptr::null_mut(),
            processes,
            sample_rate: 0.0,
            channels: 0,
        };

        let format: AudioStreamBasicDescription =
            unsafe { get_property(tap_id, kAudioTapPropertyFormat, "tap format")? };
        capture.sample_rate = format.mSampleRate;
        capture.channels = format.mChannelsPerFrame;
        log::info!(
            "tap format: {} Hz, {} ch, flags {:#x}, {} bits",
            format.mSampleRate,
            format.mChannelsPerFrame,
            format.mFormatFlags,
            format.mBitsPerChannel
        );
        if format.mBitsPerChannel != 32 {
            bail!("unexpected tap sample format: {format:?}");
        }

        let tap_uid = tap_uuid.UUIDString();
        let agg_uid = NSUUID::UUID().UUIDString();
        let yes = NSNumber::new_bool(true);
        let tap_entry = dict(&[
            (kAudioSubTapUIDKey, &tap_uid),
            (kAudioSubTapDriftCompensationKey, &yes),
        ]);
        let tap_list = NSArray::from_retained_slice(&[tap_entry]);
        let name = NSString::from_str("phenidate-tap");
        let description = dict(&[
            (kAudioAggregateDeviceNameKey, &name),
            (kAudioAggregateDeviceUIDKey, &agg_uid),
            (kAudioAggregateDeviceIsPrivateKey, &yes),
            (kAudioAggregateDeviceTapAutoStartKey, &yes),
            (kAudioAggregateDeviceTapListKey, &tap_list),
        ]);
        // SAFETY: NSDictionary is toll-free bridged to CFDictionary.
        let cf_description = unsafe { &*(Retained::as_ptr(&description) as *const CFDictionary) };
        check(
            unsafe {
                AudioHardwareCreateAggregateDevice(
                    cf_description,
                    NonNull::from(&mut capture.aggregate_id),
                )
            },
            "AudioHardwareCreateAggregateDevice",
        )?;

        let capacity = (format.mSampleRate * ring_seconds) as usize;
        let (producer, consumer) = rtrb::RingBuffer::new(capacity.max(4096));
        capture.state = Box::into_raw(Box::new(IoState {
            producer,
            dropped: 0,
        }));
        check(
            unsafe {
                AudioDeviceCreateIOProcID(
                    capture.aggregate_id,
                    Some(io_proc),
                    capture.state.cast(),
                    NonNull::from(&mut capture.io_proc),
                )
            },
            "AudioDeviceCreateIOProcID",
        )?;
        check(
            unsafe { AudioDeviceStart(capture.aggregate_id, capture.io_proc) },
            "AudioDeviceStart",
        )
        .context("is audio capture permission granted?")?;
        Ok((capture, consumer))
    }

    /// Process objects included in the tap, sorted; empty for a system-wide tap.
    pub fn processes(&self) -> &[AudioObjectID] {
        &self.processes
    }

    /// False if the tap is gone or changed format. No samples is fine: the tap
    /// auto-starts and idles while nothing plays.
    pub fn is_healthy(&self) -> bool {
        // SAFETY: `kAudioTapPropertyFormat` is an AudioStreamBasicDescription.
        let format: Result<AudioStreamBasicDescription> =
            unsafe { get_property(self.tap_id, kAudioTapPropertyFormat, "tap format") };
        match format {
            Ok(f) => f.mSampleRate == self.sample_rate && f.mChannelsPerFrame == self.channels,
            Err(e) => {
                log::warn!("{e:#}");
                false
            }
        }
    }

    pub fn dropped_samples(&self) -> u64 {
        if self.state.is_null() {
            return 0;
        }
        // Racy read of a counter only written by the IO thread; fine for diagnostics.
        unsafe { std::ptr::read_volatile(&(*self.state).dropped) }
    }
}

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    // Real-time thread: no allocation, no locking, no logging.
    let state = unsafe { &mut *(client as *mut IoState) };
    let list = unsafe { input.as_ref() };
    let buffers =
        unsafe { std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize) };
    match buffers {
        [interleaved] => {
            let channels = interleaved.mNumberChannels.max(1) as usize;
            if interleaved.mData.is_null() {
                return 0;
            }
            let samples = unsafe {
                std::slice::from_raw_parts(
                    interleaved.mData as *const f32,
                    interleaved.mDataByteSize as usize / size_of::<f32>(),
                )
            };
            let gain = 1.0 / channels as f32;
            for frame in samples.chunks_exact(channels) {
                let mono = frame.iter().sum::<f32>() * gain;
                if state.producer.push(mono).is_err() {
                    state.dropped += 1;
                }
            }
        }
        planar if !planar.is_empty() => {
            let frames = planar[0].mDataByteSize as usize / size_of::<f32>();
            let gain = 1.0 / planar.len() as f32;
            for i in 0..frames {
                let mut sum = 0.0;
                for b in planar {
                    if !b.mData.is_null() {
                        sum += unsafe { *(b.mData as *const f32).add(i) };
                    }
                }
                if state.producer.push(sum * gain).is_err() {
                    state.dropped += 1;
                }
            }
        }
        _ => {}
    }
    0
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            if self.aggregate_id != 0 {
                if self.io_proc.is_some() {
                    AudioDeviceStop(self.aggregate_id, self.io_proc);
                    AudioDeviceDestroyIOProcID(self.aggregate_id, self.io_proc);
                }
                AudioHardwareDestroyAggregateDevice(self.aggregate_id);
            }
            if !self.state.is_null() {
                drop(Box::from_raw(self.state));
            }
            if self.tap_id != 0 {
                AudioHardwareDestroyProcessTap(self.tap_id);
            }
        }
    }
}

//! Native macOS 14.2+ CoreAudio Process Tap desktop audio capture (`SpeakerChannel::Desktop`).
//!
//! Uses `AudioHardwareCreateProcessTap` with `CATapDescription` and a private CoreAudio
//! aggregate device so remote meeting audio is captured locally without requiring Screen
//! Recording permission. Falls back cleanly with a descriptive warning on macOS < 14.2 or
//! when system audio capture permission is denied.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

/// Minimum macOS version supporting `AudioHardwareCreateProcessTap` is macOS 14.2 (Sonoma).
pub const MIN_PROCESS_TAP_MACOS_MAJOR: isize = 14;
pub const MIN_PROCESS_TAP_MACOS_MINOR: isize = 2;

/// Returns `true` when the runtime macOS version supports CoreAudio Process Taps (14.2+).
#[inline]
pub fn is_macos_process_tap_supported(major: isize, minor: isize) -> bool {
    major > MIN_PROCESS_TAP_MACOS_MAJOR
        || (major == MIN_PROCESS_TAP_MACOS_MAJOR && minor >= MIN_PROCESS_TAP_MACOS_MINOR)
}

/// Categorized failure reasons when macOS system audio capture cannot start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapFailureKind {
    UnsupportedOs { major: isize, minor: isize },
    PermissionDenied(i32),
    Unavailable(String),
}

// Common CoreAudio / macOS OSStatus values observed when audio capture permission is denied.
const K_AUDIO_HARDWARE_ILLEGAL_OPERATION_ERROR: i32 = 0x6e6f_7065; // 'nope'
const K_AUDIO_HARDWARE_NOT_READY_ERROR: i32 = 0x6e72_6479; // 'nrdy'
const ERR_AUTHORIZATION_DENIED: i32 = -60005;
const K_TCC_AUDIO_CAPTURE_DENIED: i32 = -66748;

/// Classify a non-zero `OSStatus` returned by `AudioHardwareCreateProcessTap`.
pub fn classify_tap_osstatus(status: i32) -> TapFailureKind {
    match status {
        K_AUDIO_HARDWARE_ILLEGAL_OPERATION_ERROR
        | K_AUDIO_HARDWARE_NOT_READY_ERROR
        | ERR_AUTHORIZATION_DENIED
        | K_TCC_AUDIO_CAPTURE_DENIED => TapFailureKind::PermissionDenied(status),
        other => TapFailureKind::Unavailable(format!(
            "CoreAudio process tap creation failed (OSStatus {other})"
        )),
    }
}

/// Format a concise, user-facing non-fatal warning when recording falls back to microphone only.
pub fn format_desktop_capture_warning(failure: &TapFailureKind) -> String {
    match failure {
        TapFailureKind::UnsupportedOs { major, minor } => format!(
            "Remote participant audio disabled: macOS {major}.{minor} detected (requires macOS 14.2+). Recording microphone only."
        ),
        TapFailureKind::PermissionDenied(_) => {
            "Remote participant audio disabled: system audio capture permission was denied. Enable komma in System Settings → Privacy & Security → System Audio Recording Only. Recording microphone only."
                .to_string()
        }
        TapFailureKind::Unavailable(reason) => format!(
            "Remote participant audio unavailable ({reason}). Recording microphone only."
        ),
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::{self, NonNull};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::SyncSender;
    use std::time::Instant;

    use objc2::AnyThread;
    use objc2::rc::Retained;
    use objc2::runtime::AnyClass;
    use objc2_core_audio::{
        AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
        AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
        AudioHardwareDestroyAggregateDevice, AudioObjectGetPropertyData, AudioObjectID,
        AudioObjectPropertyAddress, CATapDescription, CATapMuteBehavior,
        kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
        kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapAutoStartKey,
        kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
        kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
        kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyFormat,
    };
    use objc2_core_audio_types::{
        AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, kAudioFormatFlagIsFloat,
        kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsSignedInteger,
    };
    use objc2_core_foundation::{
        CFArray, CFBoolean, CFDictionary, CFString, CFType,
    };
    use objc2_foundation::{NSArray, NSNumber, NSProcessInfo, NSString, NSUUID};

    use super::{TapFailureKind, classify_tap_osstatus, is_macos_process_tap_supported};
    use crate::audio::{AudioLevels, AudioUtterance, ChannelProcessor};
    use crate::persist::SpeakerChannel;

    const K_AUDIO_OBJECT_UNKNOWN: AudioObjectID = 0;
    const MAX_PLANAR_CHANNELS: usize = 16;

    type CreateProcessTapFn =
        unsafe extern "C-unwind" fn(Option<&CATapDescription>, *mut AudioObjectID) -> i32;
    type DestroyProcessTapFn = unsafe extern "C-unwind" fn(AudioObjectID) -> i32;

    struct TapSymbols {
        create_tap: CreateProcessTapFn,
        destroy_tap: DestroyProcessTapFn,
    }

    fn resolve_tap_symbols() -> Result<TapSymbols, TapFailureKind> {
        let process_info = NSProcessInfo::processInfo();
        let ver = process_info.operatingSystemVersion();
        if !is_macos_process_tap_supported(ver.majorVersion, ver.minorVersion) {
            return Err(TapFailureKind::UnsupportedOs {
                major: ver.majorVersion,
                minor: ver.minorVersion,
            });
        }

        if AnyClass::get(c"CATapDescription").is_none() {
            return Err(TapFailureKind::Unavailable(
                "CATapDescription class unavailable at runtime".to_string(),
            ));
        }

        let create_ptr = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"AudioHardwareCreateProcessTap".as_ptr(),
            )
        };
        let destroy_ptr = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"AudioHardwareDestroyProcessTap".as_ptr(),
            )
        };
        if create_ptr.is_null() || destroy_ptr.is_null() {
            return Err(TapFailureKind::Unavailable(
                "AudioHardwareCreateProcessTap symbol unavailable at runtime".to_string(),
            ));
        }

        Ok(TapSymbols {
            create_tap: unsafe { std::mem::transmute::<*mut c_void, CreateProcessTapFn>(create_ptr) },
            destroy_tap: unsafe {
                std::mem::transmute::<*mut c_void, DestroyProcessTapFn>(destroy_ptr)
            },
        })
    }

    /// Best-effort translation of Komma's own PID to a CoreAudio process `AudioObjectID`
    /// so Komma's own playback is excluded from the global system audio tap.
    fn current_process_audio_object_id() -> Option<AudioObjectID> {
        let pid = std::process::id() as libc::pid_t;
        let addr = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyTranslatePIDToProcessObject,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut proc_obj: AudioObjectID = K_AUDIO_OBJECT_UNKNOWN;
        let mut data_size: u32 = size_of::<AudioObjectID>() as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(
                kAudioObjectSystemObject as AudioObjectID,
                NonNull::from(&addr),
                size_of::<libc::pid_t>() as u32,
                (&pid as *const libc::pid_t).cast::<c_void>(),
                NonNull::from(&mut data_size),
                NonNull::from(&mut proc_obj).cast::<c_void>(),
            )
        };
        if status == 0 && proc_obj != K_AUDIO_OBJECT_UNKNOWN {
            Some(proc_obj)
        } else {
            None
        }
    }

    fn query_tap_format(tap_id: AudioObjectID) -> AudioStreamBasicDescription {
        let addr = AudioObjectPropertyAddress {
            mSelector: kAudioTapPropertyFormat,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut asbd = AudioStreamBasicDescription {
            mSampleRate: 48_000.0,
            mFormatID: 0,
            mFormatFlags: kAudioFormatFlagIsFloat,
            mBytesPerPacket: 0,
            mFramesPerPacket: 1,
            mBytesPerFrame: 0,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let mut data_size: u32 = size_of::<AudioStreamBasicDescription>() as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(
                tap_id,
                NonNull::from(&addr),
                0,
                ptr::null(),
                NonNull::from(&mut data_size),
                NonNull::from(&mut asbd).cast::<c_void>(),
            )
        };
        if status != 0 {
            eprintln!(
                "[komma::audio::macos] kAudioTapPropertyFormat failed (OSStatus {status}); defaulting to 48 kHz stereo f32"
            );
        }
        asbd
    }

    #[derive(Clone, Copy)]
    enum TapSampleEncoding {
        F32,
        I16,
        I32,
    }

    struct TapCallbackContext {
        proc: ChannelProcessor,
        encoding: TapSampleEncoding,
        non_interleaved: bool,
    }

    unsafe extern "C-unwind" fn tap_io_proc(
        _in_device: AudioObjectID,
        _in_now: NonNull<AudioTimeStamp>,
        in_input_data: NonNull<AudioBufferList>,
        _in_input_time: NonNull<AudioTimeStamp>,
        _out_output_data: NonNull<AudioBufferList>,
        _in_output_time: NonNull<AudioTimeStamp>,
        in_client_data: *mut c_void,
    ) -> i32 {
        if in_client_data.is_null() {
            return 0;
        }
        let ctx = unsafe { &mut *(in_client_data as *mut TapCallbackContext) };
        let abl = unsafe { in_input_data.as_ref() };
        let num_buffers = abl.mNumberBuffers as usize;
        if num_buffers == 0 {
            return 0;
        }
        let buffers = unsafe { std::slice::from_raw_parts(abl.mBuffers.as_ptr(), num_buffers) };

        if ctx.non_interleaved && num_buffers > 1 {
            if matches!(ctx.encoding, TapSampleEncoding::F32) {
                let plane_count = num_buffers.min(MAX_PLANAR_CHANNELS);
                let mut planes: [&[f32]; MAX_PLANAR_CHANNELS] = [&[]; MAX_PLANAR_CHANNELS];
                let mut valid = 0usize;
                for buf in buffers.iter().take(plane_count) {
                    if !buf.mData.is_null() && buf.mDataByteSize >= size_of::<f32>() as u32 {
                        let count = buf.mDataByteSize as usize / size_of::<f32>();
                        planes[valid] =
                            unsafe { std::slice::from_raw_parts(buf.mData as *const f32, count) };
                        valid += 1;
                    }
                }
                if valid > 0 {
                    ctx.proc.push_planar_f32(&planes[..valid]);
                }
            }
            return 0;
        }

        let buf = &buffers[0];
        if buf.mData.is_null() || buf.mDataByteSize == 0 {
            return 0;
        }
        let byte_len = buf.mDataByteSize as usize;
        match ctx.encoding {
            TapSampleEncoding::F32 => {
                let count = byte_len / size_of::<f32>();
                if count > 0 {
                    let samples =
                        unsafe { std::slice::from_raw_parts(buf.mData as *const f32, count) };
                    ctx.proc.push_interleaved(samples);
                }
            }
            TapSampleEncoding::I16 => {
                let count = byte_len / size_of::<i16>();
                if count > 0 {
                    let samples =
                        unsafe { std::slice::from_raw_parts(buf.mData as *const i16, count) };
                    ctx.proc.push_interleaved(samples);
                }
            }
            TapSampleEncoding::I32 => {
                let count = byte_len / size_of::<i32>();
                if count > 0 {
                    let samples =
                        unsafe { std::slice::from_raw_parts(buf.mData as *const i32, count) };
                    ctx.proc.push_interleaved(samples);
                }
            }
        }
        0
    }

    /// RAII guard for partial-initialization cleanup so no CoreAudio tap or aggregate
    /// device is ever leaked if a later setup step fails.
    struct SetupCleanup {
        destroy_tap: DestroyProcessTapFn,
        tap_id: AudioObjectID,
        agg_device_id: AudioObjectID,
        io_proc_id: AudioDeviceIOProcID,
        ctx_ptr: *mut TapCallbackContext,
        disarmed: bool,
    }

    impl Drop for SetupCleanup {
        fn drop(&mut self) {
            if self.disarmed {
                return;
            }
            unsafe {
                if self.agg_device_id != K_AUDIO_OBJECT_UNKNOWN && self.io_proc_id.is_some() {
                    let _ = AudioDeviceStop(self.agg_device_id, self.io_proc_id);
                    let _ = AudioDeviceDestroyIOProcID(self.agg_device_id, self.io_proc_id);
                }
                if self.agg_device_id != K_AUDIO_OBJECT_UNKNOWN {
                    let _ = AudioHardwareDestroyAggregateDevice(self.agg_device_id);
                }
                if self.tap_id != K_AUDIO_OBJECT_UNKNOWN {
                    let _ = (self.destroy_tap)(self.tap_id);
                }
                if !self.ctx_ptr.is_null() {
                    drop(Box::from_raw(self.ctx_ptr));
                }
            }
        }
    }

    /// Active macOS CoreAudio Process Tap capture stream routed into `ChannelProcessor`.
    pub struct MacProcessTapStream {
        destroy_tap: DestroyProcessTapFn,
        tap_id: AudioObjectID,
        agg_device_id: AudioObjectID,
        io_proc_id: AudioDeviceIOProcID,
        ctx_ptr: *mut TapCallbackContext,
    }

    // SAFETY: `MacProcessTapStream` owns the CoreAudio tap/aggregate handles and the heap-allocated
    // `TapCallbackContext`. While active, only CoreAudio's IOProc thread accesses `ctx_ptr`; `Drop`
    // synchronously stops and destroys the IOProc before reclaiming and flushing `ctx_ptr`.
    unsafe impl Send for MacProcessTapStream {}

    impl MacProcessTapStream {
        pub fn start(
            session_start: Instant,
            hangover_samples: usize,
            max_utterance_samples: usize,
            tx: SyncSender<AudioUtterance>,
            levels: Arc<AudioLevels>,
            partial_in_flight: Arc<AtomicBool>,
        ) -> Result<Self, TapFailureKind> {
            let symbols = resolve_tap_symbols()?;

            // Exclude Komma's own process from the global tap when CoreAudio knows our PID.
            let exclude_processes: Retained<NSArray<NSNumber>> =
                if let Some(self_obj_id) = current_process_audio_object_id() {
                    let num = NSNumber::new_u32(self_obj_id);
                    NSArray::from_retained_slice(&[num])
                } else {
                    NSArray::new()
                };

            let tap_desc = unsafe {
                CATapDescription::initStereoGlobalTapButExcludeProcesses(
                    CATapDescription::alloc(),
                    &exclude_processes,
                )
            };
            let tap_uuid = NSUUID::new();
            let tap_uid_str = tap_uuid.UUIDString().to_string();
            unsafe {
                tap_desc.setUUID(&tap_uuid);
                tap_desc.setName(&NSString::from_str("komma-desktop-tap"));
                tap_desc.setPrivate(true);
                tap_desc.setMuteBehavior(CATapMuteBehavior::Unmuted);
            }

            let mut tap_id: AudioObjectID = K_AUDIO_OBJECT_UNKNOWN;
            let tap_status = unsafe { (symbols.create_tap)(Some(&tap_desc), &mut tap_id) };
            if tap_status != 0 {
                return Err(classify_tap_osstatus(tap_status));
            }
            if tap_id == K_AUDIO_OBJECT_UNKNOWN {
                return Err(TapFailureKind::PermissionDenied(tap_status));
            }

            let mut cleanup = SetupCleanup {
                destroy_tap: symbols.destroy_tap,
                tap_id,
                agg_device_id: K_AUDIO_OBJECT_UNKNOWN,
                io_proc_id: None,
                ctx_ptr: ptr::null_mut(),
                disarmed: false,
            };

            let asbd = query_tap_format(tap_id);
            let sample_rate = if asbd.mSampleRate.is_finite() && asbd.mSampleRate >= 8_000.0 {
                asbd.mSampleRate.round() as u32
            } else {
                48_000
            };
            let channels = (asbd.mChannelsPerFrame as usize).max(1);
            let non_interleaved = (asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
            let encoding = if (asbd.mFormatFlags & kAudioFormatFlagIsFloat) != 0 {
                TapSampleEncoding::F32
            } else if (asbd.mFormatFlags & kAudioFormatFlagIsSignedInteger) != 0
                && asbd.mBitsPerChannel == 16
            {
                TapSampleEncoding::I16
            } else if (asbd.mFormatFlags & kAudioFormatFlagIsSignedInteger) != 0
                && asbd.mBitsPerChannel == 32
            {
                TapSampleEncoding::I32
            } else {
                TapSampleEncoding::F32
            };

            // Build private tap-only aggregate device description CFDictionary.
            let sub_tap_uid_key = CFString::from_str(
                kAudioSubTapUIDKey.to_str().unwrap_or("uid"),
            );
            let sub_tap_drift_key = CFString::from_str(
                kAudioSubTapDriftCompensationKey
                    .to_str()
                    .unwrap_or("drift"),
            );
            let tap_uid_cf = CFString::from_str(&tap_uid_str);
            let cf_true = CFBoolean::new(true);
            let cf_false = CFBoolean::new(false);

            let sub_tap_dict = CFDictionary::<CFString, CFType>::from_slices(
                &[sub_tap_uid_key.as_ref(), sub_tap_drift_key.as_ref()],
                &[tap_uid_cf.as_ref(), cf_true.as_ref()],
            );
            let tap_list =
                CFArray::<CFDictionary<CFString, CFType>>::from_retained_objects(&[sub_tap_dict]);

            let agg_uid_str = format!("app.komma.desktop.tap.{tap_uid_str}");
            let agg_name_key = CFString::from_str(
                kAudioAggregateDeviceNameKey.to_str().unwrap_or("name"),
            );
            let agg_uid_key = CFString::from_str(
                kAudioAggregateDeviceUIDKey.to_str().unwrap_or("uid"),
            );
            let agg_private_key = CFString::from_str(
                kAudioAggregateDeviceIsPrivateKey
                    .to_str()
                    .unwrap_or("private"),
            );
            let agg_stacked_key = CFString::from_str(
                kAudioAggregateDeviceIsStackedKey
                    .to_str()
                    .unwrap_or("stacked"),
            );
            let agg_tap_list_key = CFString::from_str(
                kAudioAggregateDeviceTapListKey.to_str().unwrap_or("taps"),
            );
            let agg_tap_autostart_key = CFString::from_str(
                kAudioAggregateDeviceTapAutoStartKey
                    .to_str()
                    .unwrap_or("tapautostart"),
            );

            let agg_name_val = CFString::from_str("komma-desktop-tap");
            let agg_uid_val = CFString::from_str(&agg_uid_str);

            let agg_desc = CFDictionary::<CFString, CFType>::from_slices(
                &[
                    agg_name_key.as_ref(),
                    agg_uid_key.as_ref(),
                    agg_private_key.as_ref(),
                    agg_stacked_key.as_ref(),
                    agg_tap_list_key.as_ref(),
                    agg_tap_autostart_key.as_ref(),
                ],
                &[
                    agg_name_val.as_ref(),
                    agg_uid_val.as_ref(),
                    cf_true.as_ref(),
                    cf_false.as_ref(),
                    tap_list.as_ref(),
                    cf_true.as_ref(),
                ],
            );

            let mut agg_device_id: AudioObjectID = K_AUDIO_OBJECT_UNKNOWN;
            let agg_status = unsafe {
                AudioHardwareCreateAggregateDevice(
                    agg_desc.as_opaque(),
                    NonNull::from(&mut agg_device_id),
                )
            };
            if agg_status != 0 || agg_device_id == K_AUDIO_OBJECT_UNKNOWN {
                return Err(TapFailureKind::Unavailable(format!(
                    "CoreAudio aggregate device creation failed (OSStatus {agg_status})"
                )));
            }
            cleanup.agg_device_id = agg_device_id;

            let proc = ChannelProcessor::new(
                SpeakerChannel::Desktop,
                sample_rate,
                channels,
                session_start,
                hangover_samples,
                max_utterance_samples,
                tx,
                levels,
                partial_in_flight,
            );
            let ctx_ptr = Box::into_raw(Box::new(TapCallbackContext {
                proc,
                encoding,
                non_interleaved,
            }));
            cleanup.ctx_ptr = ctx_ptr;

            let mut io_proc_id: AudioDeviceIOProcID = None;
            let io_status = unsafe {
                AudioDeviceCreateIOProcID(
                    agg_device_id,
                    Some(tap_io_proc),
                    ctx_ptr.cast::<c_void>(),
                    NonNull::from(&mut io_proc_id),
                )
            };
            if io_status != 0 || io_proc_id.is_none() {
                return Err(TapFailureKind::Unavailable(format!(
                    "CoreAudio IOProc registration failed (OSStatus {io_status})"
                )));
            }
            cleanup.io_proc_id = io_proc_id;

            let start_status = unsafe { AudioDeviceStart(agg_device_id, io_proc_id) };
            if start_status != 0 {
                return Err(TapFailureKind::Unavailable(format!(
                    "CoreAudio tap device start failed (OSStatus {start_status})"
                )));
            }

            cleanup.disarmed = true;
            Ok(Self {
                destroy_tap: symbols.destroy_tap,
                tap_id,
                agg_device_id,
                io_proc_id,
                ctx_ptr,
            })
        }
    }

    impl Drop for MacProcessTapStream {
        fn drop(&mut self) {
            unsafe {
                // 1. Stop IOProc synchronously so CoreAudio will no longer invoke `tap_io_proc`.
                if self.agg_device_id != K_AUDIO_OBJECT_UNKNOWN && self.io_proc_id.is_some() {
                    let _ = AudioDeviceStop(self.agg_device_id, self.io_proc_id);
                    let _ = AudioDeviceDestroyIOProcID(self.agg_device_id, self.io_proc_id);
                    self.io_proc_id = None;
                }
                // 2. Destroy aggregate device and process tap cleanly without leaking.
                if self.agg_device_id != K_AUDIO_OBJECT_UNKNOWN {
                    let _ = AudioHardwareDestroyAggregateDevice(self.agg_device_id);
                    self.agg_device_id = K_AUDIO_OBJECT_UNKNOWN;
                }
                if self.tap_id != K_AUDIO_OBJECT_UNKNOWN {
                    let _ = (self.destroy_tap)(self.tap_id);
                    self.tap_id = K_AUDIO_OBJECT_UNKNOWN;
                }
                // 3. Flush any buffered desktop speech utterance before freeing callback context.
                if !self.ctx_ptr.is_null() {
                    let mut ctx = Box::from_raw(self.ctx_ptr);
                    self.ctx_ptr = ptr::null_mut();
                    ctx.proc.flush();
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::MacProcessTapStream;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_process_tap_version_gate_requires_14_2_or_newer() {
        assert!(!is_macos_process_tap_supported(13, 6));
        assert!(!is_macos_process_tap_supported(14, 0));
        assert!(!is_macos_process_tap_supported(14, 1));
        assert!(is_macos_process_tap_supported(14, 2));
        assert!(is_macos_process_tap_supported(14, 7));
        assert!(is_macos_process_tap_supported(15, 0));
        assert!(is_macos_process_tap_supported(26, 0));
    }

    #[test]
    fn classify_tap_osstatus_identifies_permission_denials() {
        assert_eq!(
            classify_tap_osstatus(K_AUDIO_HARDWARE_ILLEGAL_OPERATION_ERROR),
            TapFailureKind::PermissionDenied(K_AUDIO_HARDWARE_ILLEGAL_OPERATION_ERROR)
        );
        assert_eq!(
            classify_tap_osstatus(ERR_AUTHORIZATION_DENIED),
            TapFailureKind::PermissionDenied(ERR_AUTHORIZATION_DENIED)
        );
        assert_eq!(
            classify_tap_osstatus(K_TCC_AUDIO_CAPTURE_DENIED),
            TapFailureKind::PermissionDenied(K_TCC_AUDIO_CAPTURE_DENIED)
        );
        assert!(matches!(
            classify_tap_osstatus(-50),
            TapFailureKind::Unavailable(_)
        ));
    }

    #[test]
    fn desktop_capture_warning_messages_are_clear_and_actionable() {
        let unsupported = format_desktop_capture_warning(&TapFailureKind::UnsupportedOs {
            major: 14,
            minor: 1,
        });
        assert!(unsupported.contains("14.1"));
        assert!(unsupported.contains("14.2"));
        assert!(unsupported.contains("microphone only"));

        let denied = format_desktop_capture_warning(&TapFailureKind::PermissionDenied(
            K_AUDIO_HARDWARE_ILLEGAL_OPERATION_ERROR,
        ));
        assert!(denied.contains("permission"));
        assert!(denied.contains("System Audio Recording Only"));
        assert!(denied.contains("microphone only"));

        let unavailable = format_desktop_capture_warning(&TapFailureKind::Unavailable(
            "aggregate device failed".to_string(),
        ));
        assert!(unavailable.contains("aggregate device failed"));
        assert!(unavailable.contains("microphone only"));
    }
}

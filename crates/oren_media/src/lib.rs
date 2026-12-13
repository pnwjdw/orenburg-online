//! FFI layer to the operating system's media encoders.
//!
//! On Windows it writes a *fragmented* MP4 with Media Foundation: H.264 or
//! HEVC video (NV12 input) and AAC audio (16-bit stereo PCM input). Fragments
//! are flushed while recording, so a file stays playable up to the last
//! fragment even when the process is killed. Hardware encoders are preferred.
//! On other systems [`Writer::create`] reports that recording is unavailable.
//!
//! This crate is the only place outside the ImGui layer with `unsafe`; every
//! block documents why the call is sound.

mod process;
pub use process::{ProcessMemory, process_memory};

use std::{path::Path, time::Duration};

/// Audio sample rate expected by [`Writer::audio`].
pub const AUDIO_RATE: u32 = 48_000;

/// Video codec inside the MP4 container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    /// H.264/AVC.
    H264,
    /// H.265/HEVC (falls back to H.264 when no encoder accepts it).
    Hevc,
}

/// Parameters fixed for the whole recording.
#[derive(Debug, Clone)]
pub struct Format {
    /// Frame width in pixels (even).
    pub width: u32,
    /// Frame height in pixels (even).
    pub height: u32,
    /// Nominal frame rate.
    pub fps: u32,
    /// Video bitrate in bits per second.
    pub bitrate: u32,
    /// Requested codec.
    pub codec: VideoCodec,
    /// AAC bitrate in kbit/s; `None` writes no audio track.
    pub audio_kbps: Option<u32>,
}

/// Local calendar time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// Year.
    pub year: u16,
    /// Month 1–12.
    pub month: u16,
    /// Day 1–31.
    pub day: u16,
    /// Hour 0–23.
    pub hour: u16,
    /// Minute.
    pub minute: u16,
    /// Second.
    pub second: u16,
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows::{
        Win32::Media::MediaFoundation::*,
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        core::{GUID, HSTRING},
    };

    fn pack(high: u32, low: u32) -> u64 {
        ((high as u64) << 32) | low as u64
    }

    fn hns(time: Duration) -> i64 {
        (time.as_nanos() / 100) as i64
    }

    fn context(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
        move |error| format!("{what}: {error}")
    }

    fn video_type(
        format: &Format,
        subtype: &GUID,
        output: bool,
    ) -> windows::core::Result<IMFMediaType> {
        // SAFETY: Media Foundation is started on this thread (`Runtime`); the
        // attribute keys and values are valid constants and plain integers.
        unsafe {
            let media = MFCreateMediaType()?;
            media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            media.SetUINT64(&MF_MT_FRAME_SIZE, pack(format.width, format.height))?;
            media.SetUINT64(&MF_MT_FRAME_RATE, pack(format.fps, 1))?;
            media.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            media.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            media.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            media.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            if output {
                media.SetUINT32(&MF_MT_AVG_BITRATE, format.bitrate)?;
            } else {
                media.SetUINT32(&MF_MT_DEFAULT_STRIDE, format.width)?;
            }
            Ok(media)
        }
    }

    fn audio_type(subtype: &GUID, kbps: Option<u32>) -> windows::core::Result<IMFMediaType> {
        // SAFETY: as in `video_type`: valid keys and integer values only.
        unsafe {
            let media = MFCreateMediaType()?;
            media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            media.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_RATE)?;
            media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            match kbps {
                Some(kbps) => {
                    media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 1000 / 8)?
                }
                None => {
                    media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                    media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_RATE * 4)?;
                }
            }
            Ok(media)
        }
    }

    fn sample(bytes: &[u8], time: i64, duration: i64) -> windows::core::Result<IMFSample> {
        let length = u32::try_from(bytes.len()).map_err(|_| windows::core::Error::empty())?;
        // SAFETY: the buffer is created with `length` bytes; `Lock` returns a
        // pointer to at least that many writable bytes until `Unlock`, and the
        // copy writes exactly `length` bytes from a slice of that length.
        unsafe {
            let buffer = MFCreateMemoryBuffer(length)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            if data.is_null() {
                buffer.Unlock()?;
                return Err(windows::core::Error::empty());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(length)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            Ok(sample)
        }
    }

    /// An open recording; lives on the thread that created it.
    pub struct Writer {
        sink: IMFSinkWriter,
        video: u32,
        audio: Option<u32>,
        frame_duration: i64,
        frame_bytes: usize,
        codec: VideoCodec,
    }

    fn open(path: &Path, format: &Format, codec: VideoCodec) -> windows::core::Result<Writer> {
        // SAFETY: Media Foundation is started on this thread; the URL is an
        // owned wide string alive for the call; all media types are fully
        // initialised above and stream indices come from `AddStream`.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.ok_or_else(windows::core::Error::empty)?;
            attributes.SetGUID(
                &MF_TRANSCODE_CONTAINERTYPE,
                &MFTranscodeContainerType_FMPEG4,
            )?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            // Never block one stream waiting for the other: the recorder feeds
            // both from one thread, and throttling stalled the picture.
            attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let url = HSTRING::from(path.as_os_str());
            let sink = MFCreateSinkWriterFromURL(&url, None, &attributes)?;
            let subtype = match codec {
                VideoCodec::H264 => MFVideoFormat_H264,
                VideoCodec::Hevc => MFVideoFormat_HEVC,
            };
            let video = sink.AddStream(&video_type(format, &subtype, true)?)?;
            sink.SetInputMediaType(
                video,
                &video_type(format, &MFVideoFormat_NV12, false)?,
                None,
            )?;
            let audio = match format.audio_kbps {
                Some(kbps) => {
                    let index = sink.AddStream(&audio_type(&MFAudioFormat_AAC, Some(kbps))?)?;
                    sink.SetInputMediaType(index, &audio_type(&MFAudioFormat_PCM, None)?, None)?;
                    Some(index)
                }
                None => None,
            };
            sink.BeginWriting()?;
            Ok(Writer {
                sink,
                video,
                audio,
                frame_duration: 10_000_000 / format.fps.max(1) as i64,
                frame_bytes: (format.width * format.height * 3 / 2) as usize,
                codec,
            })
        }
    }

    impl Writer {
        pub fn create(path: &Path, format: &Format) -> Result<Self, String> {
            match open(path, format, format.codec) {
                Ok(writer) => Ok(writer),
                Err(first) if format.codec == VideoCodec::Hevc => {
                    let _ = std::fs::remove_file(path);
                    open(path, format, VideoCodec::H264)
                        .map_err(|second| format!("HEVC: {first}; H.264: {second}"))
                }
                Err(error) => Err(context("Создание MP4")(error)),
            }
        }

        pub fn codec(&self) -> VideoCodec {
            self.codec
        }

        pub fn video(&mut self, nv12: &[u8], time: Duration) -> Result<(), String> {
            if nv12.len() != self.frame_bytes {
                return Err("неверный размер кадра".into());
            }
            let sample = sample(nv12, hns(time), self.frame_duration).map_err(context("Кадр"))?;
            // SAFETY: `video` is a stream index returned by `AddStream` and the
            // sample is a complete NV12 frame of the negotiated size.
            unsafe { self.sink.WriteSample(self.video, &sample) }.map_err(context("Кадр"))
        }

        pub fn audio(&mut self, pcm: &[i16], time: Duration) -> Result<(), String> {
            let Some(index) = self.audio else {
                return Ok(());
            };
            if pcm.is_empty() {
                return Ok(());
            }
            let bytes: Vec<u8> = pcm.iter().flat_map(|value| value.to_le_bytes()).collect();
            let duration = (pcm.len() as i64 / 2) * 10_000_000 / AUDIO_RATE as i64;
            let sample = sample(&bytes, hns(time), duration).map_err(context("Звук"))?;
            // SAFETY: `index` is the audio stream index from `AddStream`; the
            // sample holds whole 16-bit stereo frames.
            unsafe { self.sink.WriteSample(index, &sample) }.map_err(context("Звук"))
        }

        pub fn finish(self) -> Result<(), String> {
            // SAFETY: called once, on the creating thread, after all samples.
            unsafe { self.sink.Finalize() }.map_err(context("Завершение MP4"))
        }
    }

    /// COM and Media Foundation started for the current thread.
    pub struct Runtime(());

    impl Runtime {
        pub fn start() -> Result<Self, String> {
            // SAFETY: plain initialisation calls; balanced in `Drop` on the
            // same thread (the value is not `Send`, see `PhantomData` below).
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED)
                    .ok()
                    .map_err(context("COM"))?;
                if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                    CoUninitialize();
                    return Err(context("Media Foundation")(error));
                }
            }
            Ok(Self(()))
        }
    }

    impl Drop for Runtime {
        fn drop(&mut self) {
            // SAFETY: balances the successful `start` on this thread.
            unsafe {
                let _ = MFShutdown();
                CoUninitialize();
            }
        }
    }

    pub fn local_stamp() -> Stamp {
        // SAFETY: `GetLocalTime` only fills and returns a plain struct.
        let time = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        Stamp {
            year: time.wYear,
            month: time.wMonth,
            day: time.wDay,
            hour: time.wHour,
            minute: time.wMinute,
            second: time.wSecond,
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub struct Writer(());

    impl Writer {
        pub fn create(_: &Path, _: &Format) -> Result<Self, String> {
            Err("запись видео пока доступна только в Windows".into())
        }
        pub fn codec(&self) -> VideoCodec {
            VideoCodec::H264
        }
        pub fn video(&mut self, _: &[u8], _: Duration) -> Result<(), String> {
            Ok(())
        }
        pub fn audio(&mut self, _: &[i16], _: Duration) -> Result<(), String> {
            Ok(())
        }
        pub fn finish(self) -> Result<(), String> {
            Ok(())
        }
    }

    pub struct Runtime(());

    impl Runtime {
        pub fn start() -> Result<Self, String> {
            Ok(Self(()))
        }
    }

    pub fn local_stamp() -> Stamp {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        let (days, rest) = (seconds / 86_400, seconds % 86_400);
        // Civil date from days since 1970 (UTC).
        let z = days as i64 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Stamp {
            year: year as u16,
            month: month as u16,
            day: day as u16,
            hour: (rest / 3600) as u16,
            minute: (rest / 60 % 60) as u16,
            second: (rest % 60) as u16,
        }
    }
}

/// An open MP4 recording. Create, feed and finish it on one thread.
pub struct Writer {
    inner: platform::Writer,
    _thread_bound: std::marker::PhantomData<*const ()>,
}

impl Writer {
    /// Create the file at `path`.
    pub fn create(path: &Path, format: &Format) -> Result<Self, String> {
        Ok(Self {
            inner: platform::Writer::create(path, format)?,
            _thread_bound: std::marker::PhantomData,
        })
    }

    /// Codec actually used.
    pub fn codec(&self) -> VideoCodec {
        self.inner.codec()
    }

    /// Write one NV12 frame shown at `time` since the start.
    pub fn video(&mut self, nv12: &[u8], time: Duration) -> Result<(), String> {
        self.inner.video(nv12, time)
    }

    /// Write interleaved 16-bit stereo PCM at [`AUDIO_RATE`] starting at `time`.
    pub fn audio(&mut self, pcm: &[i16], time: Duration) -> Result<(), String> {
        self.inner.audio(pcm, time)
    }

    /// Flush the encoders and close the file.
    pub fn finish(self) -> Result<(), String> {
        self.inner.finish()
    }
}

/// Media runtime of the current thread; keep it alive while writing.
pub struct Runtime {
    _inner: platform::Runtime,
    _thread_bound: std::marker::PhantomData<*const ()>,
}

impl Runtime {
    /// Start the media runtime on this thread.
    pub fn start() -> Result<Self, String> {
        Ok(Self {
            _inner: platform::Runtime::start()?,
            _thread_bound: std::marker::PhantomData,
        })
    }
}

/// Local calendar time (UTC on systems without the Windows API).
pub fn local_stamp() -> Stamp {
    platform::local_stamp()
}

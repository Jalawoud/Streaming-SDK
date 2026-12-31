//! One pending receive, using the linked decoder and an already allocated
//! spare frame. The presenter remains the only caller of every provider,
//! hook and renderer. One packet has already left the transport queue.
use super::*;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

// SAFETY: Only a linked VA-API decoder with no custom policy can enter
// this type. Neither the codec nor its libva frames have a GL context or
// a presenter-thread callback. The sender relinquishes the entire handle
// before transfer. There is exactly one outstanding owner, including on
// shutdown or failed channel sends. No third-party API table is Send.
struct Owned(Option<NonNull<c_void>>);
unsafe impl Send for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(native) = self.0.take() {
            // SAFETY: a cancelled job owns the original linked decoder.
            unsafe { (LINKED.close)(native.as_ptr()) };
        }
    }
}

struct Job {
    native: Owned,
    frame: Frame,
    result: i32,
}

struct Lane {
    submit: Option<SyncSender<Job>>,
    ready: Receiver<Job>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Lane {
    fn spawn() -> Option<Self> {
        let (submit, work) = sync_channel::<Job>(1);
        let (send, ready) = sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("vaapi-download".into())
            .spawn(move || {
                while let Ok(mut job) = work.recv() {
                    let frame = &mut job.frame;
                    // SAFETY: exclusive decoder and complete negotiated planar
                    // storage. Plain VA-API codecs never use PyroWave packets.
                    job.result = unsafe {
                        (LINKED.receive)(
                            job.native.0.unwrap().as_ptr(),
                            frame.0.as_mut_ptr(),
                            frame.0.len() as i32,
                            &mut frame.1,
                            std::ptr::null(),
                            0,
                            0,
                        )
                    };
                    // Sample the same CPU clock as the linked packet adapter.
                    // Waiting for the preceding swap is not decoder work.
                    frame.4 = unsafe { ml_frame_clock() };
                    if send.send(job).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            submit: Some(submit),
            ready,
            thread: Some(thread),
        })
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.submit.take();
        // There can be only one job. The single return slot is sufficient
        // even if the presenter unwinds without collecting that last job.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
pub(super) struct Download {
    lane: Option<Lane>,
    unavailable: bool,
    reported: bool,
    ready: Option<Job>,
    output: Option<(Frame, Result<DecodeOutput>)>,
}

impl Download {
    pub(super) fn start(&mut self, decoder: &mut Decoder, frame: Frame) -> Result<Option<Frame>> {
        if self.unavailable {
            return Ok(Some(frame));
        }
        if !decoder.hardware
            || decoder.selection.is_some()
            || decoder.profile.0 & 0xf0000 != 0
            || self.output.is_some()
            || frame.0.len() != decoder.profile.size(decoder.mode)
            || !matches!(decoder.handle, DecoderHandle::Linked(_,api) if std::ptr::eq(api, &LINKED))
        {
            return Err("invalid VA-API download state".into());
        }
        if self.lane.is_none() {
            self.lane = Lane::spawn();
        }
        let Some(lane) = self.lane.as_ref() else {
            self.unavailable = true;
            eprintln!("[decode] VA-API download thread unavailable, keeping synchronous receive");
            // Keep the earlier submission. Normal receive still owns it.
            return Ok(Some(frame));
        };
        let DecoderHandle::Linked(native, _) =
            std::mem::replace(&mut decoder.handle, DecoderHandle::Downloading)
        else {
            unreachable!()
        };
        let job = Job {
            native: Owned(Some(native)),
            frame,
            result: 0,
        };
        lane.submit
            .as_ref()
            .unwrap()
            .send(job)
            .map_err(|_| "VA-API receive thread stopped")?;
        Ok(None)
    }

    // Look without waiting. A slow or failed receive must never suppress the
    // current picture. Even an empty result is retained for normal retirement.
    pub(super) fn ready_for(&mut self, sequence: u32, rtp: u32) -> bool {
        if self.ready.is_none() {
            self.ready = self
                .lane
                .as_ref()
                .and_then(|lane| lane.ready.try_recv().ok());
        }
        self.ready.as_ref().is_some_and(|job| {
            let meta = &job.frame.1;
            job.result > 0
                && job.result as usize == job.frame.0.len()
                && meta.tags[..2] == [sequence, rtp]
                && meta.lost_packets == 0
        })
    }

    pub(super) fn finish(&mut self, decoder: &mut Decoder) -> Result<()> {
        if !matches!(decoder.handle, DecoderHandle::Downloading) {
            return Err("no outstanding VA-API download".into());
        }
        let mut job = match self.ready.take() {
            Some(job) => job,
            None => self.lane.as_ref().ok_or("missing receiver")?.ready.recv()?,
        };
        let native = job.native.0.take().ok_or("missing VA-API decoder")?;
        decoder.handle = DecoderHandle::Linked(native, &LINKED);
        let result = Decoder::check_output(native, &LINKED, job.result, &job.frame, false);
        if !self.reported && matches!(result, Ok(DecodeOutput::Frame)) {
            println!("[decode] first queued VA-API frame downloaded on the decode thread");
            self.reported = true;
        }
        self.output = Some((job.frame, result));
        Ok(())
    }

    pub(super) fn take(&mut self) -> Option<(Frame, Result<DecodeOutput>)> {
        self.output.take()
    }
}

#[test]
fn catch_up_keeps_even_the_empty_and_failed_returns_for_normal_processing() {
    for (result, lost) in [(8, 0), (0, 0), (-1, 0), (7, 0), (8, 1)] {
        let (send, ready) = sync_channel(1);
        let mut download = Download {
            lane: Some(Lane {
                submit: None,
                ready,
                thread: None,
            }),
            ..Download::default()
        };
        assert!(!download.ready_for(7, 125));
        let frame = Frame(
            vec![3; 8],
            FrameMeta {
                tags: [7, 125, 1, 0],
                lost_packets: lost,
                ..Default::default()
            },
            Profile::H264,
            Mode::default(),
            1000,
            None,
        );
        send.send(Job {
            native: Owned(None),
            frame,
            result,
        })
        .unwrap();
        assert!(!download.ready_for(7, 126));
        assert!(!download.ready_for(8, 125));
        assert_eq!(download.ready_for(7, 125), result == 8 && lost == 0);
        assert_eq!(download.ready.take().unwrap().result, result);
        assert!(!download.ready_for(7, 125));
    }
}

#[test]
fn unused_download_thread_closes_without_an_outstanding_decoder() {
    let mut download = Download {
        lane: Some(Lane::spawn().unwrap()),
        ..Download::default()
    };
    assert!(download.take().is_none());
    drop(download);
}

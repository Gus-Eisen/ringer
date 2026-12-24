//! Plays an alarm sound on a loop until dropped.
//!
//! macOS preloads a built-in system sound with AVAudioPlayer, falling back to
//! `afplay`. Linux plays a chime
//! that ringer generates itself, through whichever of PipeWire (`pw-play`),
//! PulseAudio (`paplay`) or ALSA (`aplay`) is installed, so it doesn't depend
//! on a sound theme being present. If no player works, the terminal bell rings
//! instead.

use std::{
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub struct Alarm {
    stop: Sender<()>,
    handle: Option<JoinHandle<()>>,
}

impl Alarm {
    /// Schedule independently of the terminal draw loop. The native macOS
    /// player prepares its audio buffers before the countdown expires.
    pub fn schedule(end: Instant) -> Self {
        let (stop, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            #[cfg(target_os = "macos")]
            if macos::ring(end, &rx) {
                return;
            }

            if cancelled_until(&rx, end) {
                return;
            }

            let mut player = Player::new();
            while !cancelled(&rx, Duration::ZERO) {
                let Some(mut child) = player.play() else {
                    // No working player: fall back to the terminal bell.
                    use std::io::Write;
                    print!("\x07");
                    let _ = std::io::stdout().flush();
                    if cancelled(&rx, Duration::from_millis(800)) {
                        return;
                    }
                    continue;
                };
                loop {
                    if cancelled(&rx, Duration::from_millis(30)) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            if !status.success() {
                                player.skip_current();
                            }
                            break;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            player.skip_current();
                            break;
                        }
                    }
                }
            }
        });
        Self { stop, handle: Some(handle) }
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// An elapsed wait is the only outcome that permits playback to continue.
fn cancelled(rx: &Receiver<()>, duration: Duration) -> bool {
    !matches!(rx.recv_timeout(duration), Err(RecvTimeoutError::Timeout))
}

fn cancelled_until(rx: &Receiver<()>, end: Instant) -> bool {
    cancelled(rx, end.saturating_duration_since(Instant::now()))
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{cancelled, cancelled_until};
    use objc2::{AnyThread, rc::{Retained, autoreleasepool}};
    use objc2_avf_audio::AVAudioPlayer;
    use objc2_foundation::{NSString, NSURL};
    use std::{sync::mpsc::Receiver, time::{Duration, Instant}};

    const PREPARE_LEAD: Duration = Duration::from_secs(2);

    /// The player is created, used and released on the alarm worker.
    fn prepare() -> Option<Retained<AVAudioPlayer>> {
        let url = NSURL::fileURLWithPath(&NSString::from_str("/System/Library/Sounds/Glass.aiff"));
        // SAFETY: The URL is valid for the call and the player is confined to this thread.
        unsafe {
            let player = AVAudioPlayer::initWithContentsOfURL_error(AVAudioPlayer::alloc(), &url).ok()?;
            player.setNumberOfLoops(-1);
            player.prepareToPlay().then_some(player)
        }
    }

    /// True means the native player handled the alarm, including cancellation.
    /// False means the external player should be tried instead.
    pub(super) fn ring(end: Instant, rx: &Receiver<()>) -> bool {
        let prepare_at = end.checked_sub(PREPARE_LEAD).unwrap_or(end);
        if cancelled_until(rx, prepare_at) {
            return true;
        }

        autoreleasepool(|_| {
            let Some(player) = prepare() else { return false; };
            if cancelled_until(rx, end) {
                return true;
            }

            // SAFETY: All operations on this player occur on its owning worker.
            unsafe {
                if !player.play() {
                    return false;
                }
                while !cancelled(rx, Duration::from_millis(250)) {
                    if !player.isPlaying() {
                        return false;
                    }
                }
                player.stop();
            }
            true
        })
    }

    #[cfg(test)]
    mod tests {
        #[test]
        #[ignore = "requires the macOS audio device; silent manual smoke test"]
        fn native_player_prepares_plays_and_stops() {
            objc2::rc::autoreleasepool(|_| {
                let player = super::prepare().expect("prepare the system sound");
                unsafe {
                    player.setVolume(0.0);
                    assert!(player.play());
                    assert!(player.isPlaying());
                    player.stop();
                    assert!(!player.isPlaying());
                }
            });
        }
    }
}

/// Tries each candidate command in turn, remembering the first that works.
struct Player {
    candidates: Vec<Vec<String>>,
    current: usize,
    /// A generated sound file to delete when the alarm stops.
    temp_file: Option<std::path::PathBuf>,
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(path) = &self.temp_file {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Player {
    fn play(&mut self) -> Option<Child> {
        while let Some(cmd) = self.candidates.get(self.current) {
            let spawned = Command::new(&cmd[0])
                .args(&cmd[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match spawned {
                Ok(child) => return Some(child),
                // Not installed: move on to the next candidate.
                Err(_) => self.current += 1,
            }
        }
        None
    }

    fn skip_current(&mut self) {
        self.current += 1;
    }
}

#[cfg(target_os = "macos")]
impl Player {
    fn new() -> Self {
        let cmd = |args: &[&str]| args.iter().map(|s| s.to_string()).collect();
        Self {
            candidates: vec![cmd(&["afplay", "/System/Library/Sounds/Glass.aiff"])],
            current: 0,
            temp_file: None,
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl Player {
    fn new() -> Self {
        let Some(path) = chime::write() else {
            return Self { candidates: Vec::new(), current: 0, temp_file: None };
        };
        let arg = path.to_string_lossy().into_owned();
        let cmd = |args: &[&str]| args.iter().map(|s| s.to_string()).collect();
        Self {
            candidates: vec![
                cmd(&["pw-play", &arg]),
                cmd(&["paplay", &arg]),
                cmd(&["aplay", "-q", &arg]),
            ],
            current: 0,
            temp_file: Some(path),
        }
    }
}

/// Generates the alarm chime as a WAV file.
#[cfg(any(not(target_os = "macos"), test))]
mod chime {
    use std::{f32::consts::TAU, path::PathBuf};

    const RATE: u32 = 44_100;
    const SECONDS: f32 = 1.2;
    /// C6, a bright bell-like pitch.
    const BASE_HZ: f32 = 1046.5;
    /// (frequency multiple, loudness, decay rate) for each partial.
    const PARTIALS: [(f32, f32, f32); 3] = [(1.0, 1.0, 3.0), (2.0, 0.4, 5.0), (3.0, 0.2, 8.0)];

    /// Writes the chime to the temp directory and returns its path.
    #[cfg_attr(test, allow(dead_code))]
    pub fn write() -> Option<PathBuf> {
        let path = std::env::temp_dir().join(format!("ringer-alarm-{}.wav", std::process::id()));
        std::fs::write(&path, wav()).ok()?;
        Some(path)
    }

    /// 16-bit mono PCM WAV bytes.
    pub fn wav() -> Vec<u8> {
        let samples = (RATE as f32 * SECONDS) as u32;
        let data_len = samples * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&RATE.to_le_bytes());
        out.extend_from_slice(&(RATE * 2).to_le_bytes()); // bytes per second
        out.extend_from_slice(&2u16.to_le_bytes()); // bytes per frame
        out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        let total: f32 = PARTIALS.iter().map(|p| p.1).sum();
        for i in 0..samples {
            let t = i as f32 / RATE as f32;
            // 5 ms fade-in avoids a click at the start.
            let attack = (t / 0.005).min(1.0);
            let v: f32 = PARTIALS
                .iter()
                .map(|&(mult, amp, decay)| amp * (-decay * t).exp() * (TAU * BASE_HZ * mult * t).sin())
                .sum();
            let sample = (v / total * attack * 0.8 * i16::MAX as f32) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_deadline() {
        let (_tx, rx) = mpsc::channel();
        let end = Instant::now() + Duration::from_millis(30);
        assert!(!cancelled_until(&rx, end));
        assert!(Instant::now() >= end);
    }

    #[test]
    fn cancellation_interrupts_the_wait() {
        let (tx, rx) = mpsc::channel();
        tx.send(()).unwrap();
        assert!(cancelled_until(&rx, Instant::now() + Duration::from_secs(60)));
    }

    #[test]
    fn chime_is_a_valid_wav() {
        let wav = super::chime::wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_len + 8, wav.len());
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(data_len + 44, wav.len());
    }
}

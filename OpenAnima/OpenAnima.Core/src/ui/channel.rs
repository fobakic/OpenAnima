//! Thread-safe, non-blocking channels connecting the eframe UI and the Win32 Overlay Engine.

use std::path::PathBuf;
use crossbeam_channel::{Receiver, Sender};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::SetEvent;

#[derive(Debug, Clone)]
pub struct OverlayLaunchParams {
    pub file_path: PathBuf,
    pub x: i32,
    pub y: i32,
    pub fps: i32,
    pub alpha: f64,
    pub scale: f64,
    pub smooth: bool,
    pub always_on_top: bool,
    pub click_through: bool,
    pub physics: bool,
    pub bouncy: bool,
    pub chroma_enabled: bool,
    pub chroma_color: [u8; 3],
    pub chroma_tolerance: u8,
    pub chroma_contiguous: bool,
    pub chroma_feather: u8,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct PetLaunchParams {
    pub file_path: PathBuf,
    pub x: i32,
    pub y: i32,
    pub alpha: f64,
    pub scale: f64,
    pub smooth: bool,
    pub always_on_top: bool,
    pub click_through: bool,
    pub bouncy: bool,
    pub unique_enabled: bool,
    pub chroma_enabled: bool,
    pub chroma_color: [u8; 3],
    pub chroma_tolerance: u8,
    pub chroma_contiguous: bool,
    pub chroma_feather: u8,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct HotkeyBinding {
    pub profile_id: String,
    pub modifiers: u32,
    pub virtual_key: u32,
    pub display_text: String,
}

#[derive(Debug)]
pub enum EngineCommand {
    Play {
        params: OverlayLaunchParams,
        reply: Sender<Result<u64, String>>,
    },
    PlayPet {
        params: PetLaunchParams,
        reply: Sender<Result<u64, String>>,
    },
    SetPetUnique {
        overlay_id: u64,
        enabled: bool,
    },
    ListPetStates {
        reply: Sender<Vec<(u64, String)>>,
    },
    Stop {
        overlay_id: u64,
    },
    SetPosition {
        overlay_id: u64,
        x: i32,
        y: i32,
    },
    SetScale {
        overlay_id: u64,
        scale: f64,
    },
    SetFps {
        overlay_id: u64,
        fps: i32,
    },
    SetSmooth {
        overlay_id: u64,
        smooth: bool,
    },
    SetAlpha {
        overlay_id: u64,
        alpha: f32,
    },
    SetTopmost {
        overlay_id: u64,
        always_on_top: bool,
    },
    SetClickThrough {
        overlay_id: u64,
        click_through: bool,
    },
    SetPhysics {
        overlay_id: u64,
        physics: bool,
    },
    SetBouncy {
        overlay_id: u64,
        bouncy: bool,
    },
    SetChroma {
        overlay_id: u64,
        enabled: bool,
        color: [u8; 3],
        tolerance: u8,
        contiguous: bool,
        feather: u8,
    },
    HideAll,
    ShowAll,
    ListOverlays {
        reply: Sender<Vec<u64>>,
    },
    SyncHotkeys {
        enabled: bool,
        bindings: Vec<HotkeyBinding>,
        reply: Sender<Vec<(String, String, bool)>>,
    },
    TriggerLoad {
        dir: PathBuf,
        reply: Sender<Result<String, String>>,
    },
    TriggerStart {
        id: String,
        reply: Sender<Result<(), String>>,
    },
    TriggerStop {
        id: String,
    },
    TriggerRemove {
        id: String,
    },
    TriggerPollStates {
        reply: Sender<Vec<(String, bool, bool, f32)>>,
    },
    SetUiActive(bool),
    Quit,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    OverlayDestroyed { overlay_id: u64 },
    OverlayMoved { overlay_id: u64, x: i32, y: i32 },
    TriggerFired { id: String, score: f32 },
    ProfileHotkeyPressed { profile_id: String },
}

/// A wrapper around `crossbeam_channel::Sender<EngineCommand>` that also
/// signals a Win32 Event, waking up `MsgWaitForMultipleObjects` with 0 ms latency.
#[derive(Clone)]
pub struct EngineChannelSender {
    tx: Sender<EngineCommand>,
    wakeup_event: isize,
}

unsafe impl Send for EngineChannelSender {}
unsafe impl Sync for EngineChannelSender {}

impl EngineChannelSender {
    pub fn new(tx: Sender<EngineCommand>, wakeup_event: HANDLE) -> Self {
        Self {
            tx,
            wakeup_event: wakeup_event.0 as isize,
        }
    }

    pub fn send(&self, cmd: EngineCommand) -> Result<(), crossbeam_channel::SendError<EngineCommand>> {
        self.tx.send(cmd)?;
        unsafe {
            let handle = HANDLE(self.wakeup_event as *mut _);
            if !handle.0.is_null() {
                let _ = SetEvent(handle);
            }
        }
        Ok(())
    }
}

pub fn create_engine_channels(wakeup_event: HANDLE) -> (EngineChannelSender, Receiver<EngineCommand>, Sender<EngineEvent>, Receiver<EngineEvent>) {
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<EngineCommand>();
    let (evt_tx, evt_rx) = crossbeam_channel::unbounded::<EngineEvent>();
    let sender = EngineChannelSender::new(cmd_tx, wakeup_event);
    (sender, cmd_rx, evt_tx, evt_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_channel_send_and_receive() {
        let (sender, cmd_rx, evt_tx, evt_rx) = create_engine_channels(HANDLE(std::ptr::null_mut()));

        sender.send(EngineCommand::HideAll).unwrap();
        match cmd_rx.recv().unwrap() {
            EngineCommand::HideAll => {}
            other => panic!("Unexpected command: {:?}", other),
        }

        evt_tx.send(EngineEvent::OverlayDestroyed { overlay_id: 42 }).unwrap();
        match evt_rx.recv().unwrap() {
            EngineEvent::OverlayDestroyed { overlay_id } => assert_eq!(overlay_id, 42),
            other => panic!("Unexpected event: {:?}", other),
        }
    }
}

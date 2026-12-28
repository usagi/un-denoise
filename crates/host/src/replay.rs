//! Plays a take on one device, for the person at this PC.
use super::*;
use crate::tape::{Needle, Player, Take};

/// The output that Windows uses for most programs.
pub fn default_output() -> io::Result<Device> {
    let _apt = Apartment::enter()?;
    unsafe {
        let e: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let device = e.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let id = owned_string(device.GetId()?)?;
        let name = friendly(&device).unwrap_or_else(|_| id.clone());
        Ok(Device {
            id,
            name,
            input: false,
        })
    }
}

/// Returns at the end of the take, after `player.stop`, or when the device fails.
pub fn play(take: &Take, output_id: &str, player: &Player) -> io::Result<()> {
    let _apt = Apartment::enter()?;
    let output = Session::open(output_id, Way::Render)?;
    let mut needle = Needle::new(player);
    let mut on = true;
    let mut last = Instant::now();
    unsafe {
        let render: IAudioRenderClient = output.client.GetService()?;
        let mut started = false;
        loop {
            let pad = output.client.GetCurrentPadding()?;
            if !player.waits() {
                let heard = needle.place.saturating_sub(pad as usize);
                player.at.store(heard as u32, Relaxed);
            }
            if !on && pad == 0 {
                return Ok(());
            }
            let n = output.size.saturating_sub(pad);
            if on && n > 0 {
                let data = render.GetBuffer(n)?;
                if data.is_null() {
                    render.ReleaseBuffer(0, 0)?;
                    return Err(io::Error::other("null render buffer"));
                }
                let target = std::slice::from_raw_parts_mut(data.cast::<f32>(), n as usize * 2);
                on = needle.fill(target, take, player);
                render.ReleaseBuffer(n, 0)?;
                last = Instant::now();
            }
            if !started {
                output.client.Start()?;
                started = true;
            }
            if WaitForMultipleObjects(&[output.event.0], false, 20) == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            if last.elapsed() > Duration::from_secs(1) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "audio endpoint stalled",
                ));
            }
        }
    }
}

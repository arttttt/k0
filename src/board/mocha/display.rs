//! A temporary frame and the kernel share staging RAM. Release it before storage.
use super::{LEFT_HOST, RESOLUTION, pins};
use crate::hardware::{EntryMemory, soc::tegra124::Clocks};
use k0::{
    boot::Error,
    config::request::DisplayRequest,
    drivers::{Timer, display::tegra::Display},
    probe::Trace,
};

pub(super) fn run(
    clocks: &mut Clocks,
    timer: &impl Timer,
    _ram: &mut EntryMemory<'_>,
    request: DisplayRequest,
    release: bool,
    mut trace: Option<&mut Trace<'_>>,
) -> Result<(), Error> {
    if request == DisplayRequest::PanelState {
        let trace = trace.ok_or(Error::Tree)?;
        use k0::probe::display::Stream;
        let (samples, requests) = pins::PANEL.observe(|pin| clocks.sample_pin(pin));
        let (inputs, head) = clocks.panel_state(timer, RESOLUTION);
        let stream =
            if requests.panel_requested() && head.as_ref().is_ok_and(|h| h.streaming(LEFT_HOST)) {
                Stream::Running
            } else {
                Stream::Unknown
            };
        let pins = k0::probe::display::PanelPins {
            reset: Some(samples.reset),
            vsp: Some(samples.vsp),
            vsn: Some(samples.vsn),
            backlight_io: Some(samples.backlight_io),
        };
        trace.panel_state(inputs, head, pins, stream);
        return Ok(());
    }
    if request == DisplayRequest::Off && (release || trace.is_none()) {
        return Ok(());
    }
    // A combined boot reserves the shared trace slots for release verification.
    let result = clocks.with_display(timer, |io, dsi, soc| {
        let display = Display::new(io, timer, RESOLUTION);
        #[cfg(feature = "logo")]
        if request == DisplayRequest::Logo && dsi {
            let observer = if release { None } else { trace.as_deref_mut() };
            return super::logo::show(display, soc.display_translation(), _ram, observer);
        }
        if !release && let Some(t) = trace.as_deref_mut() {
            if request == DisplayRequest::Inspect {
                k0::probe::display::window(display, soc.display_translation(), t);
            } else {
                let colors = dsi && request == DisplayRequest::Colors;
                k0::probe::display::inspect(display, colors, t);
            }
        }
        Ok(0)
    });
    let stage = match result {
        Ok(shown) => shown?,
        Err(reason) => {
            if request.standalone()
                && !release
                && let Some(t) = trace.as_deref_mut()
            {
                t.display_skipped(reason);
            }
            0
        }
    };
    if request == DisplayRequest::Logo
        && release
        && let Some(t) = trace
    {
        t.boot_logo(stage);
    }
    Ok(())
}

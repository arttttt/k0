//! The port keeps the boot frame live until the storage session finishes.
use super::{LEFT_HOST, RESOLUTION, pins};
use crate::hardware::{EntryMemory, soc::tegra124::Clocks};
use k0::{
    boot::Error,
    config::request::DisplayRequest,
    drivers::{Timer, display::tegra::Display},
    probe::Trace,
};

#[cfg(feature = "logo")]
use k0::drivers::display::tegra::Scanout;

pub(super) fn run<'a>(
    clocks: &mut Clocks,
    timer: &impl Timer,
    _ram: &mut EntryMemory<'a>,
    #[cfg(feature = "logo")] held: &mut Option<Scanout<'a>>,
    request: DisplayRequest,
    verification: Option<&k0::config::request::Verification<'_>>,
    mut trace: Option<&mut Trace<'_>>,
) -> Result<(), Error> {
    let release = verification.is_some();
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
            use super::logo::{Mode, show};
            let mode = if release {
                Mode::Boot {
                    held,
                    fullscreen: verification.is_some_and(|request| request.signed_plan),
                }
            } else {
                Mode::Probe(trace.as_deref_mut().ok_or(Error::Tree)?)
            };
            return show(display, soc.display_translation(), _ram, mode);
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

#[cfg(all(feature = "logo", feature = "storage"))]
pub(super) fn finish(
    clocks: &mut Clocks,
    timer: &impl Timer,
    live: Scanout<'_>,
    #[cfg(feature = "split")] destination: &mut super::Destination,
) -> Result<(), Error> {
    let ready = clocks.with_display(timer, |io, dsi, _soc| {
        if !dsi {
            return false;
        }
        #[cfg(feature = "split")]
        if let super::Destination::Release(target) = destination
            && target.keep_frame(|| {
                _soc.display_translation()[2] == 0
                    && Display::new(io, timer, RESOLUTION)
                        .confirms(&live, super::logo::SCREEN.address)
            })
        {
            return true;
        }
        Display::new(io, timer, RESOLUTION).retire(live)
    });
    if matches!(ready, Ok(true)) {
        Ok(())
    } else {
        Err(Error::Scanout)
    }
}

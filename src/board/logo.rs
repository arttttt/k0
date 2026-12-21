//! Place the build's two opaque assets on any linear RGBA display.
use k0::{
    config::request::Verification,
    drivers::display::{Band, Frame},
};

const WIDTH: u16 = 512;
const LOGO_HEIGHT: u16 = 256;
const CAPTION_HEIGHT: u16 = 64;
const BOTTOM_MARGIN: u16 = 64;
const BLACK: u32 = u32::from_ne_bytes([0, 0, 0, 255]);
const LOGO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rle"));
const VERSION: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/version.rle"));

#[derive(Clone, Copy)]
pub(super) enum Area {
    Compact,
    Full,
}

impl Area {
    pub fn for_boot(request: &Verification<'_>) -> Self {
        if request.signed_plan {
            Self::Full
        } else {
            Self::Compact
        }
    }

    pub fn layout(self, width: u16, height: u16) -> Option<Layout> {
        let center = height.checked_sub(LOGO_HEIGHT)? / 2;
        let bottom = height.checked_sub(BOTTOM_MARGIN)?;
        let caption = bottom.checked_sub(CAPTION_HEIGHT)?;
        if width < WIDTH || center + LOGO_HEIGHT > caption {
            return None;
        }
        let (width, height, top) = match self {
            Self::Compact => (WIDTH, bottom - center, center),
            Self::Full => (width, height, 0),
        };
        Some(Layout {
            width,
            height,
            top,
            center: center - top,
            caption: caption - top,
        })
    }
}

pub(super) struct Layout {
    width: u16,
    height: u16,
    pub top: u16,
    center: u16,
    caption: u16,
}

impl Layout {
    pub fn render<'a>(
        self,
        allocate: impl FnOnce(u32, u32) -> Option<&'a mut [u32]>,
    ) -> Option<Frame<'a>> {
        let bands = [
            Band {
                top: self.center,
                height: LOGO_HEIGHT,
                runs: LOGO,
            },
            Band {
                top: self.caption,
                height: CAPTION_HEIGHT,
                runs: VERSION,
            },
        ];
        let pixels = allocate(u32::from(self.width) * u32::from(self.height), BLACK)?;
        Frame::centered(self.width, self.height, WIDTH, &bands, BLACK, pixels)
    }
}

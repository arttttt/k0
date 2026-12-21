//! Read-only Fastboot. One complete command per packet. Boot admission
//! uses a digest from the port, never one supplied by the USB peer.
use sha2::{Digest, Sha256};
pub mod usb;

/// Host exits that need no image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Continue,
    Bootloader,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Reply<'a, T> {
    Data([u8; 8]),
    Size([u8; 8]),
    Okay(&'a [u8]),
    Fail(&'static [u8]),
    Exit(Exit),
    /// A staged image. It leaves with the OKAY reply only.
    Boot(T),
    More,
}
const REPLY_PACKET: usize = 64;
const PREFIX: usize = 4;
impl<T> Reply<'_, T> {
    pub fn packet(&self, out: &mut [u8; REPLY_PACKET]) -> usize {
        let (prefix, data): (&[u8; PREFIX], &[u8]) = match self {
            Self::Data(size) => (b"DATA", size),
            Self::Size(size) => (b"OKAY", size),
            Self::Okay(msg) => (b"OKAY", msg),
            Self::Fail(msg) => (b"FAIL", msg),
            Self::Exit(_) | Self::Boot(_) => (b"OKAY", b""),
            Self::More => return 0,
        };
        out[..PREFIX].copy_from_slice(prefix);
        let start = if matches!(self, Self::Size(_)) {
            out[PREFIX..PREFIX + 2].copy_from_slice(b"0x");
            PREFIX + 2
        } else {
            PREFIX
        };
        let n = data.len().min(out.len() - start);
        out[start..start + n].copy_from_slice(&data[..n]);
        start + n
    }
}
enum State {
    Idle,
    Receiving(usize),
    Ready,
}
/// The port owns the download buffer and decides its size. A disconnect,
/// a reset, a new download or a failed reply clears it.
pub struct Session<'a> {
    ram: &'a mut [u8],
    digest: [u8; 32],
    product: &'a [u8],
    state: State,
    used: usize,
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn hex(value: usize) -> [u8; 8] {
    core::array::from_fn(|i| b"0123456789abcdef"[(value >> (28 - 4 * i)) & 15])
}
fn valid_product(product: &[u8]) -> bool {
    !product.is_empty() && product.iter().all(u8::is_ascii_graphic)
}
impl<'a> Session<'a> {
    pub fn new(product: &'a str, ram: &'a mut [u8], digest: [u8; 32]) -> Option<Self> {
        if !valid_product(product.as_bytes())
            || product.len() > REPLY_PACKET - PREFIX
            || ram.is_empty()
            || ram.len() > crate::loader::stage::LIMIT as usize
            || digest == [0; 32]
        {
            return None;
        }
        Some(Self {
            ram,
            digest,
            product: product.as_bytes(),
            state: State::Idle,
            used: 0,
        })
    }
    pub fn disconnect(&mut self) {
        self.ram[..self.used].fill(0);
        self.used = 0;
        self.state = State::Idle;
    }

    /// The callback must finish validation and staging synchronously and
    /// return what the port needs at handoff. The object leaves with
    /// Reply::Boot only; the download buffer is cleared before the reply.
    /// The image command line is not available afterwards.
    pub fn receive<T>(
        &mut self,
        bytes: &[u8],
        stage: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Reply<'_, T> {
        if let State::Receiving(total) = self.state {
            if bytes.len() > total - self.used {
                self.disconnect();
                return Reply::Fail(b"download overrun");
            }
            self.ram[self.used..self.used + bytes.len()].copy_from_slice(bytes);
            self.used += bytes.len();
            if self.used < total {
                return Reply::More;
            }
            self.state = State::Ready;
            return Reply::Okay(b"");
        }
        if bytes.is_empty() {
            return Reply::More;
        }
        if bytes.len() > REPLY_PACKET || !bytes.iter().all(|b| b.is_ascii_graphic()) {
            self.disconnect();
            return Reply::Fail(b"bad command");
        }
        if let Some(size) = bytes.strip_prefix(b"download:") {
            self.disconnect();
            if size.len() != 8 || !size.iter().all(u8::is_ascii_hexdigit) {
                return Reply::Fail(b"bad size");
            }
            let len = usize::from_str_radix(core::str::from_utf8(size).unwrap(), 16).unwrap();
            if len == 0 || len > self.ram.len() {
                return Reply::Fail(b"too large or empty");
            }
            self.state = State::Receiving(len);
            return Reply::Data(hex(len));
        }
        match bytes {
            b"getvar:version" => Reply::Okay(b"0.4"),
            b"getvar:version-bootloader" => Reply::Okay(b"k0"),
            b"getvar:product" => Reply::Okay(self.product),
            b"getvar:max-download-size" => Reply::Size(hex(self.ram.len())),
            b"getvar:is-userspace" => Reply::Okay(b"no"),
            b"boot" => {
                // The digest is checked before anything is staged. The port
                // decides in its callback whether the image suits the board.
                let image = &self.ram[..self.used];
                let staged = if matches!(self.state, State::Ready)
                    && <[u8; 32]>::from(Sha256::digest(image)) == self.digest
                {
                    stage(image)
                } else {
                    None
                };
                self.disconnect();
                match staged {
                    Some(prepared) => Reply::Boot(prepared),
                    None => Reply::Fail(b"image rejected"),
                }
            }
            b"continue" | b"reboot-bootloader" => {
                self.disconnect();
                Reply::Exit(if bytes == b"continue" {
                    Exit::Continue
                } else {
                    Exit::Bootloader
                })
            }
            _ => {
                self.disconnect();
                Reply::Fail(b"unsupported")
            }
        }
    }
}

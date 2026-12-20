#![cfg(feature = "fastboot")]
#![forbid(unsafe_code)]
use k0::fastboot::{
    Exit, Reply, Session,
    usb::{self, Bulk},
};
use sha2::{Digest, Sha256};
struct Link<'a> {
    request: &'a [u8],
    response: Vec<u8>,
    lost: bool,
}
impl Bulk for Link<'_> {
    type Error = ();
    fn receive(&mut self, out: &mut [u8; 512]) -> Result<usize, ()> {
        out[..self.request.len()].copy_from_slice(self.request);
        Ok(self.request.len())
    }
    fn send(&mut self, bytes: &[u8]) -> Result<(), ()> {
        if self.lost {
            return Err(());
        }
        self.response.extend_from_slice(bytes);
        Ok(())
    }
}
#[test]
fn no_boot_after_overrun_disconnect_or_failed_ack() {
    let mut ram = [0; 512];
    let mut session = Session::new("mocha", &mut ram, Sha256::digest(b"test").into()).unwrap();
    let mut bus = Link {
        request: b"getvar:version-bootloader",
        response: Vec::new(),
        lost: false,
    };
    assert_eq!(usb::step(&mut bus, &mut session, |_| panic!()), Ok(None));
    assert_eq!(bus.response, b"OKAYk0");
    assert_eq!(&usb::interface(true)[5..8], &[255, 66, 3]);
    assert_eq!(&usb::interface(false)[13..15], &[64, 0]);
    for cmd in [
        b"flash:boot".as_slice(),
        b"erase:APP",
        b"download:00000000",
        b"download:00000201",
        b"download:1234",
        b"download:0000ffff",
        b"boot",
    ] {
        assert!(matches!(session.receive(cmd, |_| panic!()), Reply::Fail(_)));
    }
    for bad in [b"ab".as_slice(), b"wrong", b"evil", b"test"] {
        assert!(matches!(
            session.receive(b"download:00000004", |_| panic!()),
            Reply::Data(_)
        ));
        let reply = session.receive(bad, |_| panic!());
        if reply == Reply::More {
            session.disconnect();
        }
        bus.request = b"boot";
        bus.lost = bad == b"test";
        let result = usb::step(&mut bus, &mut session, |image| image == b"test");
        assert!(if bus.lost {
            result.is_err()
        } else {
            result == Ok(None)
        });
        assert!(matches!(
            session.receive(b"boot", |_| panic!()),
            Reply::Fail(_)
        ));
    }
    session.receive(b"download:00000004", |_| panic!());
    assert_eq!(session.receive(b"te", |_| panic!()), Reply::More);
    assert_eq!(session.receive(b"st", |_| panic!()), Reply::Okay(b""));
    assert_eq!(
        session.receive(b"boot", |b| b == b"test"),
        Reply::Exit(Exit::Boot)
    );
    assert_eq!(
        session.receive(b"reboot-bootloader", |_| panic!()),
        Reply::Exit(Exit::Bootloader)
    );
    drop(session);
    assert_eq!(ram, [0; 512]);
}

#[test]
#[ignore = "uses the server fastboot client over a private loopback socket and K0_CONTROL"]
fn client() {
    use k0::{boot::buffers::Buffers, loader::stage};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        process::Command,
        time::Duration,
    };
    let path = std::env::var("K0_CONTROL").unwrap();
    let image = std::fs::read(&path).unwrap();
    let mut ram = vec![0; 20 * 1024 * 1024];
    let mut session = Session::new("mocha", &mut ram, Sha256::digest(&image).into()).unwrap();
    for args in [["getvar", "version-bootloader"], ["boot", path.as_str()]] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut child = Command::new("fastboot")
            .args(["-s", &format!("tcp:{addr}")])
            .args(args)
            .spawn()
            .unwrap();
        let (mut client, _) = listener.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        client.write_all(b"FB01").unwrap();
        let mut magic = [0; 4];
        client.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"FB01");
        let mut staged = false;
        let mut queried = false;
        loop {
            let mut size = [0; 8];
            if client.read_exact(&mut size).is_err() {
                break;
            }
            let n = u64::from_be_bytes(size) as usize;
            assert!(n <= ram_limit());
            let mut packet = vec![0; n];
            client.read_exact(&mut packet).unwrap();
            let reply = session.receive(&packet, |data| {
                let mut kernel = vec![0; image.len()];
                let mut initrd = vec![0; image.len()];
                let mut tree = vec![0; image.len()];
                staged = stage::downloaded(data, |[k, r, t]| {
                    Some(Buffers {
                        starts: [0; 3],
                        parts: [
                            kernel.get_mut(..k as usize)?,
                            initrd.get_mut(..r as usize)?,
                            tree.get_mut(..t as usize)?,
                        ],
                    })
                })
                .is_some();
                staged
            });
            queried |= reply == Reply::Okay(b"k0");
            let mut out = [0; 64];
            let n = reply.packet(&mut out);
            if n > 0 {
                client.write_all(&(n as u64).to_be_bytes()).unwrap();
                client.write_all(&out[..n]).unwrap();
            }
            if matches!(reply, Reply::Exit(_)) {
                break;
            }
        }
        session.disconnect();
        assert!(child.wait().unwrap().success());
        assert!(if args[0] == "boot" { staged } else { queried });
    }
}
fn ram_limit() -> usize {
    20 * 1024 * 1024
}

fn model_profile() -> usb::profile::Profile<'static> {
    usb::profile::Profile::new(
        usb::profile::Identity {
            vendor_id: 1,
            product_id: 1,
            serial: "model",
            product: "mocha",
        },
        Sha256::digest(b"test").into(),
    )
    .unwrap()
}

#[path = "fastboot/device.rs"]
mod device;

#[path = "fastboot/link.rs"]
mod link;

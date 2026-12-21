#![cfg(feature = "fastboot")]
#![forbid(unsafe_code)]
use k0::fastboot::{
    Exit, Reply, Session,
    usb::{self, Action, Bulk, Failure, Step},
};
use sha2::{Digest, Sha256};

fn reject(_: &[u8]) -> Option<()> {
    panic!("an unauthenticated image reached staging")
}

#[test]
fn no_boot_after_overrun_disconnect_or_failed_ack() {
    let mut ram = [0; 512];
    let mut session = Session::new("mocha", &mut ram, Sha256::digest(b"test").into()).unwrap();
    assert_eq!(
        session.receive(b"getvar:version-bootloader", reject),
        Reply::Okay(b"k0")
    );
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
        assert!(matches!(session.receive(cmd, reject), Reply::Fail(_)));
    }
    for bad in [b"ab".as_slice(), b"wrong", b"evil", b"test"] {
        assert!(matches!(
            session.receive(b"download:00000004", reject),
            Reply::Data(_)
        ));
        let reply = session.receive(bad, reject);
        if reply == Reply::More {
            session.disconnect();
        }
        let boot = session.receive(b"boot", |image| (image == b"test").then_some(()));
        assert_eq!(matches!(boot, Reply::Boot(_)), bad == b"test");
        assert!(matches!(session.receive(b"boot", reject), Reply::Fail(_)));
    }
    session.receive(b"download:00000004", reject);
    assert_eq!(session.receive(b"te", reject), Reply::More);
    assert_eq!(session.receive(b"st", reject), Reply::Okay(b""));
    assert_eq!(
        session.receive(b"boot", |image| {
            (image == b"test").then_some(image.len())
        }),
        Reply::Boot(4)
    );
    assert_eq!(
        session.receive(b"continue", reject),
        Reply::Exit(Exit::Continue)
    );
    assert_eq!(
        session.receive(b"reboot-bootloader", reject),
        Reply::Exit(Exit::Bootloader)
    );
    drop(session);
    assert_eq!(ram, [0; 512]);
}

#[test]
fn only_the_boot_reply_carries_a_staged_object() {
    let digest: [u8; 32] = Sha256::digest(b"test").into();
    let mut ram = [0; 64];
    let mut session = Session::new("mocha", &mut ram, digest).unwrap();
    session.receive(b"download:00000004", reject);
    session.receive(b"test", reject);
    // The digest matches, but the port refuses the image for this board.
    assert_eq!(
        session.receive(b"boot", |_| None::<()>),
        Reply::Fail(b"image rejected")
    );
    // The download was consumed by the attempt.
    assert_eq!(
        session.receive(b"boot", |image| Some(image.len())),
        Reply::Fail(b"image rejected")
    );
    drop(session);
    assert_eq!(ram, [0; 64]);
}

#[test]
fn the_port_decides_the_download_buffer() {
    let digest: [u8; 32] = Sha256::digest(b"test").into();
    let mut ram = vec![0; 21 * 1024 * 1024];
    assert!(Session::new("mocha", &mut ram, digest).is_none());
    ram.truncate(ram_limit());
    let mut session = Session::new("mocha", &mut ram, digest).unwrap();
    let mut response = [0; 64];
    let reply = session.receive(b"getvar:max-download-size", reject);
    let n = reply.packet(&mut response);
    drop(session);
    assert_eq!(
        &response[..n],
        format!("OKAY0x{:08x}", ram.len()).as_bytes()
    );
}

#[test]
#[ignore = "uses the server fastboot client over a private loopback socket and K0_CONTROL"]
fn client() {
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
                staged = stage::prepare(data);
                staged.then_some(())
            });
            queried |= reply == Reply::Okay(b"k0");
            let mut out = [0; 64];
            let n = reply.packet(&mut out);
            if n > 0 {
                client.write_all(&(n as u64).to_be_bytes()).unwrap();
                client.write_all(&out[..n]).unwrap();
            }
            if matches!(reply, Reply::Exit(_) | Reply::Boot(_)) {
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

#[path = "fastboot/stage.rs"]
mod stage;

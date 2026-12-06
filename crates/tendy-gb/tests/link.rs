//! The link cable: two ports on one cable swap a byte, on a pipe and on a socket (#98).
//!
//! Pan Docs, "Serial Data Transfer (Link Cable)": the master's clock shifts both shift
//! registers, and each side ends holding the other's byte.

use std::time::{Duration, Instant};

use tendy_gb::link;
use tendy_gb::serial::Serial;

/// A port plugged into `link`, with the byte `sb` about to go out at the internal clock (a
/// master).
fn master(link: tendy_gb::link::Link, sb: u8) -> Serial {
    let mut serial = Serial::new();
    serial.attach(Some(link));
    serial.write(0xFF01, sb);
    serial.write(0xFF02, 0x81);
    serial
}

/// A port plugged into `link`, with the byte `sb` about to go out at the peer's clock (a slave).
fn slave(link: tendy_gb::link::Link, sb: u8) -> Serial {
    let mut serial = Serial::new();
    serial.attach(Some(link));
    serial.write(0xFF01, sb);
    serial.write(0xFF02, 0x80);
    serial
}

/// Runs both ports until each holds the other's byte: `0x12` out and `0x34` back.
fn run_until_swapped(first: &mut Serial, second: &mut Serial, budget: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < budget {
        for _ in 0..1024 {
            first.tick();
            second.tick();
        }
        // A socket moves its bytes on its own threads; a pipe has them already.
        std::thread::sleep(Duration::from_micros(200));
        if first.sb == 0x34 && second.sb == 0x12 {
            return true;
        }
    }
    false
}

#[test]
fn two_ports_on_a_pipe_swap_bytes() {
    let (first_link, second_link) = link::pipe();
    let mut first = master(first_link, 0x12);
    let mut second = slave(second_link, 0x34);

    assert!(
        run_until_swapped(&mut first, &mut second, Duration::from_secs(1)),
        "the pair swaps without a socket"
    );
    assert_eq!(first.sb, 0x34, "the master ends holding the slave's byte");
    assert_eq!(second.sb, 0x12, "the slave ends holding the master's byte");
    assert_eq!(first.out.last(), Some(&0x12), "the log holds what was sent");
    assert_eq!(
        second.out.last(),
        Some(&0x34),
        "the log holds what was sent"
    );
    assert_eq!(
        first.read(0xFF02) & 0x80,
        0x00,
        "the transfer cleared SC.7 on both ends"
    );
}

#[test]
fn two_windows_on_one_port_swap_bytes() {
    // The port the two app windows would meet on: one the system says is free right now.
    let port = {
        let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
        probe.local_addr().expect("its address").port()
    };
    let host = link::tcp_host(port).expect("the host listens");
    let guest = link::tcp_player2(port);
    let started = Instant::now();
    while host.status() != link::LinkStatus::Connected && started.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.status(), link::LinkStatus::Connected);

    let mut first = master(host, 0x12);
    let mut second = slave(guest, 0x34);

    assert!(
        run_until_swapped(&mut first, &mut second, Duration::from_secs(5)),
        "two windows on one port swap a byte"
    );
    assert_eq!(first.sb, 0x34);
    assert_eq!(second.sb, 0x12);
}

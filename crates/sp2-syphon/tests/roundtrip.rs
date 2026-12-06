//! End-to-end tests for the Syphon backend that run on macOS without any
//! external application.
//!
//! The client connects to a [`ServerDescription`] built from the server's own
//! UUID instead of going through [`sp2_syphon::SyphonDirectory`], so these
//! tests do not depend on `NSDistributedNotificationCenter` delivery or on a
//! pumped main-thread run loop. They exercise the parts that only exist at
//! runtime: `CFMessagePort` messaging, keyed-archive payloads, the global
//! `IOSurface`, surface replacement and retirement.
//!
//! `cargo test` runs these on the macOS CI job.

#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use sp2_core::{PixelBuffer, PixelFormat, SenderBackend};
use sp2_syphon::{ServerDescription, ServerOptions, SyphonClient, SyphonServer};

const FORMAT: PixelFormat = PixelFormat::Bgra8Unorm;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Connect a client directly to `server` without the server directory.
fn connect(server: &SyphonServer) -> SyphonClient {
    let description = ServerDescription::new(server.uuid().to_owned(), server.name(), "sp2 test");
    SyphonClient::connect(&description).expect("client should connect to the running server")
}

/// B,G,R,A pattern that makes row order and channel order visible.
fn pattern(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut pixels = vec![0u8; FORMAT.min_buffer_len(width, height)];
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            pixels[i] = (x as u8).wrapping_add(seed);
            pixels[i + 1] = y as u8;
            pixels[i + 2] = (x as u8).wrapping_mul(3).wrapping_add(seed);
            pixels[i + 3] = 0xff;
        }
    }
    pixels
}

fn send(server: &mut SyphonServer, pixels: &[u8], width: u32, height: u32) {
    server
        .send_pixels(PixelBuffer::packed(pixels, width, height, FORMAT).expect("valid buffer"))
        .expect("send_pixels should succeed");
}

/// Poll `client` until it reports a frame, or panic after [`TIMEOUT`].
fn receive(client: &mut SyphonClient) -> (Vec<u8>, u32, u32) {
    let deadline = Instant::now() + TIMEOUT;
    let mut pixels = Vec::new();
    while Instant::now() < deadline {
        if client.update().expect("update should succeed") {
            if let Some(frame) = client.receive_pixels(&mut pixels).expect("receive") {
                return (pixels, frame.width, frame.height);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no frame received within {TIMEOUT:?}");
}

#[test]
fn cpu_roundtrip_preserves_pixels() {
    let (width, height) = (64, 48);
    let mut server = SyphonServer::new("sp2 roundtrip", width, height, ServerOptions::default())
        .expect("server should start");
    let mut client = connect(&server);

    let expected = pattern(width, height, 0);
    send(&mut server, &expected, width, height);

    let (received, frame_width, frame_height) = receive(&mut client);
    assert_eq!((frame_width, frame_height), (width, height));
    assert_eq!(received, expected, "received pixels differ from published");
    assert_eq!(client.frame_id(), 1, "one frame should have been received");
}

#[test]
fn resize_is_visible_to_client() {
    let mut server =
        SyphonServer::new("sp2 resize", 32, 32, ServerOptions::default()).expect("server starts");
    let mut client = connect(&server);

    send(&mut server, &pattern(32, 32, 1), 32, 32);
    let (_, width, height) = receive(&mut client);
    assert_eq!((width, height), (32, 32));

    // A new surface is published through `UpdateSurfaceID`.
    server.resize(80, 40).expect("resize");
    let expected = pattern(80, 40, 2);
    send(&mut server, &expected, 80, 40);

    let (received, width, height) = receive(&mut client);
    assert_eq!(
        (width, height),
        (80, 40),
        "client should follow the new surface"
    );
    assert_eq!(received, expected);
}

#[test]
fn dropping_the_server_retires_the_client() {
    let mut server =
        SyphonServer::new("sp2 retire", 16, 16, ServerOptions::default()).expect("server starts");
    let mut client = connect(&server);

    send(&mut server, &pattern(16, 16, 3), 16, 16);
    receive(&mut client);
    assert!(!client.is_retired());

    drop(server);

    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if client.is_retired() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("client was not told about server retirement within {TIMEOUT:?}");
}

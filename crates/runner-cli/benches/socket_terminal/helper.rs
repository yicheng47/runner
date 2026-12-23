use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const BURST_BYTES: usize = 50 * 1024 * 1024;

#[cfg(unix)]
fn raw_input() {
    unsafe {
        let mut attrs = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(libc::STDIN_FILENO, &mut attrs), 0);
        libc::cfmakeraw(&mut attrs);
        assert_eq!(
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &attrs),
            0
        );
    }
}

#[cfg(windows)]
fn raw_input() {
    use windows_sys::Win32::System::Console::*;
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0;
        assert_ne!(GetConsoleMode(input, &mut mode), 0);
        mode &= !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT);
        assert_ne!(SetConsoleMode(input, mode), 0);
    }
}

fn input_until_eot(mut consume: impl FnMut(u8)) {
    let mut input = io::stdin().lock();
    let mut byte = [0];
    while input.read(&mut byte).unwrap() == 1 && byte[0] != 4 {
        consume(byte[0]);
    }
}

pub fn run(args: &[String]) {
    let mode = args[0].as_str();
    raw_input();
    let mut out = io::stdout().lock();
    out.write_all(b"BENCH_READY\r\n").unwrap();
    out.flush().unwrap();
    fs::write(&args[1], []).unwrap();
    match mode {
        "echo" => input_until_eot(|byte| {
            out.write_all(&[byte]).unwrap();
            out.flush().unwrap();
        }),
        "burst" => {
            let mut byte = [0];
            while byte[0] != b'G' {
                io::stdin().read_exact(&mut byte).unwrap();
            }
            let mut file = fs::File::open(&args[2]).unwrap();
            assert_eq!(file.metadata().unwrap().len(), BURST_BYTES as u64);
            let mut buf = [0; 64 * 1024];
            for _ in 0..BURST_BYTES / buf.len() {
                file.read_exact(&mut buf).unwrap();
                out.write_all(&buf).unwrap();
            }
            out.write_all(b"\r\nBENCH_DONE\r\n").unwrap();
            out.flush().unwrap();
            input_until_eot(|_| {});
        }
        "stream" | "stream-echo" => {
            let go = Path::new(&args[2]);
            let stop = Path::new(&args[3]);
            let deadline = Instant::now() + Duration::from_secs(60);
            while !go.exists() && !stop.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            let (tx, rx) = mpsc::channel();
            if mode == "stream-echo" {
                let stop = stop.to_owned();
                thread::spawn(move || {
                    let mut count = 0u64;
                    let mut input = io::stdin().lock();
                    let mut byte = [0];
                    loop {
                        match input.read(&mut byte).unwrap() {
                            0 if !stop.exists() && Instant::now() < deadline => {
                                thread::sleep(Duration::from_millis(1));
                            }
                            0 => break,
                            _ if byte[0] == 4 => break,
                            _ if byte[0] == b'W' => count += 1,
                            _ => {}
                        }
                    }
                    let _ = tx.send(count);
                });
            } else {
                tx.send(0).unwrap();
            }
            let block = format!("{}\r\n", "s".repeat(78)).repeat(80);
            let mut bytes = 0u64;
            while !stop.exists() && Instant::now() < deadline {
                out.write_all(block.as_bytes()).unwrap();
                out.flush().unwrap();
                bytes += block.len() as u64;
                thread::sleep(Duration::from_millis(1));
            }
            let consumed = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
            let timed_out = u8::from(consumed.is_err() || Instant::now() >= deadline);
            let stats = format!(
                "streamed_bytes={bytes} inputs_consumed={} timed_out={timed_out}",
                consumed.unwrap_or_default()
            );
            let tmp = format!("{}.tmp", args[4]);
            fs::write(&tmp, stats).unwrap();
            fs::rename(tmp, &args[4]).unwrap();
            if timed_out == 0 {
                input_until_eot(|_| {});
            }
        }
        _ => panic!("unknown helper {mode}"),
    }
}

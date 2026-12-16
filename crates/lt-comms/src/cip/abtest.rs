//! Test harness around libplctag's `ab_server` (built by
//! `cargo xtask ab-server`, listening on loopback only).

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Finds the server under the target directory by walking up from the
/// test executable.
pub fn exe() -> PathBuf {
    let name = if cfg!(windows) {
        "ab_server.exe"
    } else {
        "ab_server"
    };
    if let Some(p) = std::env::var_os("LT_AB_SERVER") {
        return PathBuf::from(p);
    }
    let me = std::env::current_exe().unwrap_or_default();
    for dir in me.ancestors() {
        let p = dir.join("ab_server").join(name);
        if p.is_file() {
            return p;
        }
    }
    panic!(
        "ab_server not found under the target directory. Run `cargo xtask ab-server` once \
         (needs CMake), or set LT_AB_SERVER to its path."
    );
}

/// A running `ab_server`, killed on drop.
pub struct AbServer {
    child: Child,
    /// Its port on 127.0.0.1.
    pub port: u16,
}

impl AbServer {
    /// Starts the server with ControlLogix behaviour, path `1,0`, and the
    /// given `--tag` definitions (for example `PV:REAL[1]`).
    pub fn start(tags: &[&str]) -> Self {
        let port = {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let mut cmd = Command::new(exe());
        cmd.arg("--plc=ControlLogix")
            .arg("--path=1,0")
            .arg(format!("--port={port}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for t in tags {
            cmd.arg(format!("--tag={t}"));
        }
        let child = cmd.spawn().unwrap();
        let t0 = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "ab_server did not start"
            );
            thread::sleep(Duration::from_millis(20));
        }
        Self { child, port }
    }

    /// Its address.
    pub fn addr(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], self.port))
    }
}

impl Drop for AbServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod spike {
    use super::super::attrs::{CipPath, PlcFamily, TagAttrs, TagName};
    use super::super::ffi::{ReadTag, Status};
    use super::super::proxy::{Direction, Proxy, ProxyConfig};
    use super::*;

    #[test]
    #[ignore = "spike: prints libplctag traffic"]
    fn print_libplctag_traffic() {
        let server =
            AbServer::start(&["PV:REAL[1]", "SP:REAL[1]", "Mode:DINT[1]", "Big:REAL[400]"]);
        let proxy = Proxy::start(ProxyConfig {
            controller: server.addr(),
            label: "spike".into(),
            max_requests_per_s: 1000.0,
            capture: true,
        })
        .unwrap();
        let mk = |n: &str, count: u16| {
            ReadTag::create(&TagAttrs {
                proxy_port: proxy.port(),
                path: CipPath::parse("1,0").unwrap(),
                family: PlcFamily::ControlLogix,
                name: TagName::parse(n).unwrap(),
                elem_count: count,
                packing: false,
            })
            .unwrap()
        };
        let tags = vec![
            mk("PV", 1),
            mk("SP", 1),
            mk("Mode", 1),
            mk("Big", 400),
            mk("@tags", 1),
        ];
        let wait = |tags: &[ReadTag]| {
            let t0 = Instant::now();
            loop {
                let st: Vec<Status> = tags.iter().map(|t| t.status()).collect();
                if st.iter().all(|s| *s != Status::Pending)
                    || t0.elapsed() > Duration::from_secs(10)
                {
                    return st;
                }
                thread::sleep(Duration::from_millis(2));
            }
        };
        println!("create: {:?}", wait(&tags));
        for t in &tags {
            t.start_read();
        }
        println!("read: {:?}", wait(&tags));
        for t in &tags {
            println!(
                "bytes {} type {:02X?}",
                t.bytes().unwrap().len(),
                t.type_bytes()
            );
        }
        drop(tags);
        thread::sleep(Duration::from_millis(300));
        println!("alarm: {:?}", proxy.alarm());
        println!("stats: {:#?}", proxy.stats());
        for f in proxy.capture() {
            let d = if f.direction == Direction::ToController {
                ">"
            } else {
                "<"
            };
            let hex: Vec<String> = f
                .bytes
                .iter()
                .take(90)
                .map(|b| format!("{b:02X}"))
                .collect();
            println!("{d} {:.3} {} {}", f.t, f.bytes.len(), hex.join(" "));
        }
    }
}

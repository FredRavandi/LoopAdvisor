//! The I/O worker: the only thread that writes files. It owns the session
//! spool, the log file, settings saves, exports, bench results and
//! screenshots, so that neither the UI thread nor the source worker ever
//! waits on the disk.

use crate::settings::{self, Settings};
use crate::worker::{Row, Wake};
use crossbeam_channel::{Receiver, Sender, unbounded};
use lt_core::config::SignalId;
use lt_core::events::AuditEvent;
use lt_core::session::SessionMeta;
use lt_report::analysis_file::AnalysisFile;
use lt_report::report::{Outputs, build::Job};
use lt_report::sha256::file_sha256_hex;
use lt_report::{AuditLog, SessionWriter};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

/// Work for the I/O thread.
#[derive(Debug)]
pub enum IoCmd {
    /// Start a new spool (any previous one is closed).
    SpoolStart {
        /// Spool id from [`next_spool_id`].
        id: u64,
        /// CSV path.
        path: PathBuf,
        /// Session metadata.
        meta: Box<SessionMeta>,
        /// Columns.
        columns: Vec<SignalId>,
    },
    /// Rows for spool `id` (ignored if that spool is no longer open).
    SpoolRows {
        /// Spool id.
        id: u64,
        /// Rows.
        rows: Vec<Row>,
    },
    /// Write spool `id`'s buffered rows to disk.
    SpoolFlush(u64),
    /// Flush spool `id` and report its row count ([`IoEvent::Spooled`]).
    SpoolCount(u64),
    /// Close spool `id`.
    SpoolStop(u64),
    /// Save the settings file.
    SaveSettings(Box<Settings>),
    /// One line for the log file.
    Log(String),
    /// Write a window of data as a session (CSV + meta).
    Export {
        /// CSV path.
        path: PathBuf,
        /// Metadata.
        meta: Box<SessionMeta>,
        /// Columns.
        columns: Vec<SignalId>,
        /// Rows.
        rows: Vec<Row>,
        /// Audit log to record the file in, with its SHA-256.
        audit: Option<PathBuf>,
    },
    /// Write a text file (bench results).
    WriteText {
        /// Path.
        path: PathBuf,
        /// Contents.
        text: String,
    },
    /// Write an RGBA image as a 24-bit BMP (screenshots for the user guide
    /// and for checking layouts).
    WriteBmp {
        /// Path.
        path: PathBuf,
        /// Width in pixels.
        width: usize,
        /// Height in pixels.
        height: usize,
        /// RGBA bytes, row-major from the top.
        rgba: Vec<u8>,
    },
    /// Write an RGBA image as a PNG (24-bit colour; the alpha channel is
    /// dropped). Used for the Help screenshots.
    WritePng {
        /// Path.
        path: PathBuf,
        /// Width in pixels.
        width: usize,
        /// Height in pixels.
        height: usize,
        /// RGBA bytes, row-major from the top.
        rgba: Vec<u8>,
    },
    /// Decode a PNG that is compiled into the program ([`IoEvent::Image`]).
    DecodePng {
        /// The image name.
        name: String,
        /// The PNG bytes.
        bytes: &'static [u8],
    },
    /// Build and write a report ([`IoEvent::Report`]). The files are logged
    /// as exports in the audit log at `audit`, with their SHA-256.
    Report {
        /// The request; the executable's hash is filled in here.
        job: Box<Job>,
        /// Audit log to record the files in.
        audit: Option<PathBuf>,
    },
    /// Read an analysis file ([`IoEvent::Analysis`]).
    ReadAnalysis {
        /// The file.
        path: PathBuf,
        /// A missing file is not an error (opening a session looks for one).
        optional: bool,
    },
    /// Flush and end the thread.
    Shutdown,
}

/// Results reported back to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum IoEvent {
    /// A file was written.
    Wrote(PathBuf),
    /// Rows written so far to spool `id`.
    Spooled {
        /// Spool id.
        id: u64,
        /// Data rows written.
        rows: u64,
    },
    /// A report was written, or why it was not.
    Report(Result<Box<Outputs>, String>),
    /// An analysis file was read. `None` means there is none (optional).
    Analysis {
        /// The file asked for.
        path: PathBuf,
        /// The contents, or why they cannot be used.
        file: Result<Option<Box<AnalysisFile>>, String>,
    },
    /// An image was decoded, or why it was not.
    Image {
        /// The image name.
        name: String,
        /// RGBA pixels, or the reason.
        result: Result<DecodedImage, String>,
    },
    /// Something failed.
    Error(String),
}

/// A decoded picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// RGBA bytes, row-major from the top.
    pub rgba: Vec<u8>,
}

/// Encodes RGBA pixels as a 24-bit PNG.
pub fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if rgba.len() != width * height * 4 {
        return Err(format!(
            "{} bytes for a {width} x {height} picture",
            rgba.len()
        ));
    }
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let (w, h) = (
        u32::try_from(width).map_err(|e| e.to_string())?,
        u32::try_from(height).map_err(|e| e.to_string())?,
    );
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgb).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// Decodes a PNG of any colour type to 8-bit RGBA.
pub fn decode_png(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or("the picture is too large")?;
    let mut buf = vec![0u8; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return Err("an indexed picture was not expanded".into()),
    };
    Ok(DecodedImage {
        width: info.width as usize,
        height: info.height as usize,
        rgba,
    })
}

/// The UI's side of the I/O worker.
#[derive(Debug, Clone)]
pub struct IoHandle {
    /// Commands.
    pub tx: Sender<IoCmd>,
    /// Results.
    pub rx: Receiver<IoEvent>,
}

/// Starts the I/O thread. `log_path` is the log file (appended to). Join
/// the returned thread after sending [`IoCmd::Shutdown`] so that nothing
/// queued is lost at exit.
pub fn spawn(
    settings_path: Option<PathBuf>,
    log_path: Option<PathBuf>,
    audit_path: Option<PathBuf>,
    wake: Wake,
) -> Result<(IoHandle, std::thread::JoinHandle<()>), String> {
    let (tx, rx) = unbounded::<IoCmd>();
    let (ev_tx, ev_rx) = unbounded::<IoEvent>();
    let thread = std::thread::Builder::new()
        .name("io-worker".into())
        .spawn(move || run(rx, ev_tx, settings_path, log_path, audit_path, wake))
        .map_err(|e| format!("cannot start the I/O worker: {e}"))?;
    Ok((IoHandle { tx, rx: ev_rx }, thread))
}

struct Spool {
    id: u64,
    writer: SessionWriter,
    last_flush: Instant,
    failed: bool,
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => std::fs::create_dir_all(p)
            .map_err(|e| format!("cannot create folder {}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// Largest spool, rows (about 1 GB for ten loops).
const MAX_SPOOL_ROWS: u64 = 2_000_000;

static EXE_SHA256: OnceLock<Option<String>> = OnceLock::new();

/// SHA-256 of the running executable, computed once (it is read from disk,
/// so call it from the I/O thread only).
pub fn exe_sha256() -> Option<String> {
    EXE_SHA256
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| file_sha256_hex(&p).ok())
        })
        .clone()
}

/// The cached audit log of the I/O thread. A failure to write is logged and
/// never fatal; the log is reopened if the data folder changes.
struct Audit(Option<AuditLog>);

impl Audit {
    fn log(&mut self, path: &Path, event: &AuditEvent) {
        if self.0.as_ref().is_none_or(|l| l.path() != path) {
            self.0 = match AuditLog::open(path) {
                Ok(l) => Some(l),
                Err(e) => {
                    tracing::warn!("audit log not written: {e}");
                    None
                }
            };
        }
        if let Some(l) = self.0.as_mut()
            && let Err(e) = l.append(event)
        {
            tracing::warn!("audit log: {e}");
        }
    }
}

static SPOOL_IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A new spool id.
pub fn next_spool_id() -> u64 {
    SPOOL_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Largest log file before it is rotated to `.1`.
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

fn open_log(path: &Path) -> Option<std::fs::File> {
    ensure_parent(path).ok()?;
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

fn run(
    rx: Receiver<IoCmd>,
    ev: Sender<IoEvent>,
    settings_path: Option<PathBuf>,
    log_path: Option<PathBuf>,
    audit_path: Option<PathBuf>,
    wake: Wake,
) {
    let mut audit = Audit(None);
    if let Some(p) = &audit_path {
        audit.log(
            p,
            &AuditEvent::SessionStart {
                time: SystemTime::now(),
                user: lt_report::report::build::windows_user(),
                app_version: env!("CARGO_PKG_VERSION").into(),
                exe_sha256: exe_sha256(),
            },
        );
    }
    let mut spool: Option<Spool> = None;
    let mut log = log_path.as_deref().and_then(open_log);
    let report = |e: IoEvent| {
        let _ = ev.send(e);
        wake();
    };
    loop {
        let cmd = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(c) => c,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if let Some(s) = spool.as_mut()
                    && s.last_flush.elapsed() > Duration::from_secs(1)
                {
                    let _ = s.writer.flush();
                    s.last_flush = Instant::now();
                }
                if let Some(l) = log.as_mut() {
                    let _ = l.flush();
                }
                continue;
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
        match cmd {
            IoCmd::SpoolStart {
                id,
                path,
                meta,
                columns,
            } => {
                if let Some(mut s) = spool.take() {
                    let _ = s.writer.flush();
                }
                match ensure_parent(&path).and_then(|()| {
                    SessionWriter::create(&path, &meta, &columns).map_err(|e| e.to_string())
                }) {
                    Ok(writer) => {
                        tracing::info!("spooling to {}", path.display());
                        spool = Some(Spool {
                            id,
                            writer,
                            last_flush: Instant::now(),
                            failed: false,
                        });
                    }
                    Err(e) => report(IoEvent::Error(format!("spool not started: {e}"))),
                }
            }
            IoCmd::SpoolRows { id, rows } => {
                if let Some(s) = spool.as_mut().filter(|s| s.id == id && !s.failed) {
                    if s.writer.rows() >= MAX_SPOOL_ROWS {
                        s.failed = true;
                        report(IoEvent::Error(format!(
                            "spool stopped at {MAX_SPOOL_ROWS} rows; the trend continues"
                        )));
                        continue;
                    }
                    for r in &rows {
                        if let Err(e) = s.writer.append(r.t, r.utc, &r.values) {
                            s.failed = true;
                            report(IoEvent::Error(format!("spool stopped: {e}")));
                            break;
                        }
                    }
                    if s.last_flush.elapsed() > Duration::from_secs(1) {
                        let _ = s.writer.flush();
                        s.last_flush = Instant::now();
                    }
                }
            }
            IoCmd::SpoolFlush(id) => {
                if let Some(s) = spool.as_mut().filter(|s| s.id == id) {
                    let _ = s.writer.flush();
                }
            }
            IoCmd::SpoolCount(id) => {
                if let Some(s) = spool.as_mut().filter(|s| s.id == id) {
                    let _ = s.writer.flush();
                    report(IoEvent::Spooled {
                        id,
                        rows: s.writer.rows(),
                    });
                }
            }
            IoCmd::SpoolStop(id) => {
                if spool.as_ref().is_some_and(|s| s.id == id)
                    && let Some(mut s) = spool.take()
                {
                    let _ = s.writer.flush();
                }
            }
            IoCmd::SaveSettings(s) => {
                if let Some(path) = &settings_path {
                    let res = settings::to_text(&s).and_then(|text| {
                        ensure_parent(path)?;
                        std::fs::write(path, text)
                            .map_err(|e| format!("cannot save settings to {}: {e}", path.display()))
                    });
                    if let Err(e) = res {
                        report(IoEvent::Error(e));
                    }
                }
            }
            IoCmd::Log(line) => {
                if let Some(l) = log.as_mut() {
                    let _ = l.write_all(line.as_bytes());
                }
            }
            IoCmd::Export {
                path,
                meta,
                columns,
                rows,
                audit: audit_to,
            } => {
                let res = ensure_parent(&path).and_then(|()| {
                    let mut w =
                        SessionWriter::create(&path, &meta, &columns).map_err(|e| e.to_string())?;
                    for r in &rows {
                        w.append(r.t, r.utc, &r.values).map_err(|e| e.to_string())?;
                    }
                    w.flush().map_err(|e| e.to_string())
                });
                match res {
                    Ok(()) => {
                        if let Some(p) = &audit_to {
                            audit.log(
                                p,
                                &AuditEvent::Export {
                                    time: SystemTime::now(),
                                    path: path.display().to_string(),
                                    sha256: file_sha256_hex(&path).ok(),
                                },
                            );
                        }
                        report(IoEvent::Wrote(path));
                    }
                    Err(e) => report(IoEvent::Error(format!("export failed: {e}"))),
                }
            }
            IoCmd::WriteText { path, text } => {
                let res = ensure_parent(&path).and_then(|()| {
                    std::fs::write(&path, text)
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))
                });
                match res {
                    Ok(()) => report(IoEvent::Wrote(path)),
                    Err(e) => report(IoEvent::Error(e)),
                }
            }
            IoCmd::WriteBmp {
                path,
                width,
                height,
                rgba,
            } => {
                let res = ensure_parent(&path).and_then(|()| {
                    std::fs::write(&path, bmp(width, height, &rgba))
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))
                });
                match res {
                    Ok(()) => report(IoEvent::Wrote(path)),
                    Err(e) => report(IoEvent::Error(e)),
                }
            }
            IoCmd::WritePng {
                path,
                width,
                height,
                rgba,
            } => {
                let res = encode_png(width, height, &rgba).and_then(|bytes| {
                    ensure_parent(&path)?;
                    std::fs::write(&path, bytes)
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))
                });
                match res {
                    Ok(()) => report(IoEvent::Wrote(path)),
                    Err(e) => report(IoEvent::Error(e)),
                }
            }
            IoCmd::DecodePng { name, bytes } => {
                report(IoEvent::Image {
                    result: decode_png(bytes),
                    name,
                });
            }
            IoCmd::Report {
                mut job,
                audit: audit_to,
            } => {
                job.meta.exe_sha256 = exe_sha256();
                match job.run() {
                    Ok(out) => {
                        if let Some(p) = &audit_to {
                            for f in out.files() {
                                let sha256 = if f == out.html {
                                    Some(out.html_sha256.clone())
                                } else {
                                    file_sha256_hex(f).ok()
                                };
                                audit.log(
                                    p,
                                    &AuditEvent::Export {
                                        time: SystemTime::now(),
                                        path: f.display().to_string(),
                                        sha256,
                                    },
                                );
                            }
                        }
                        report(IoEvent::Report(Ok(Box::new(out))));
                    }
                    Err(e) => report(IoEvent::Report(Err(e.to_string()))),
                }
            }
            IoCmd::ReadAnalysis { path, optional } => {
                let file = if optional && !path.exists() {
                    Ok(None)
                } else {
                    AnalysisFile::read(&path)
                        .map(|f| Some(Box::new(f)))
                        .map_err(|e| e.to_string())
                };
                report(IoEvent::Analysis { path, file });
            }
            IoCmd::Shutdown => break,
        }
    }
    if let Some(p) = &audit_path {
        audit.log(
            p,
            &AuditEvent::SessionEnd {
                time: SystemTime::now(),
            },
        );
    }
    if let Some(mut s) = spool.take() {
        let _ = s.writer.flush();
    }
    if let Some(l) = log.as_mut() {
        let _ = l.flush();
    }
}

/// Encodes RGBA pixels (top row first) as an uncompressed 24-bit BMP
/// (BITMAPINFOHEADER, bottom-up rows padded to 4 bytes).
pub fn bmp(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    let row = (width * 3).div_ceil(4) * 4;
    let data = row * height;
    let size = 54 + data;
    let mut out = Vec::with_capacity(size);
    let u32le = |v: usize| (v as u32).to_le_bytes();
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&u32le(size));
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&u32le(54));
    out.extend_from_slice(&u32le(40));
    out.extend_from_slice(&u32le(width));
    out.extend_from_slice(&u32le(height));
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&u32le(data));
    out.extend_from_slice(&[0x13, 0x0B, 0, 0, 0x13, 0x0B, 0, 0]);
    out.extend_from_slice(&[0; 8]);
    for y in (0..height).rev() {
        let start = out.len();
        for x in 0..width {
            let i = (y * width + x) * 4;
            let px = rgba.get(i..i + 3).unwrap_or(&[0, 0, 0]);
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        out.resize(start + row, 0);
    }
    out
}

/// A `tracing` writer that sends each formatted line to the I/O worker.
#[derive(Clone)]
pub struct LogWriter {
    tx: Sender<IoCmd>,
    echo: bool,
}

impl LogWriter {
    /// Logs through `tx`; `echo` also prints to standard error (debug runs).
    pub fn new(tx: Sender<IoCmd>, echo: bool) -> Self {
        Self { tx, echo }
    }
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.echo {
            let _ = std::io::stderr().write_all(buf);
        }
        let _ = self
            .tx
            .send(IoCmd::Log(String::from_utf8_lossy(buf).into_owned()));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// A wake function that does nothing (tests).
#[cfg(test)]
pub fn no_wake() -> Wake {
    std::sync::Arc::new(|| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_layout() {
        // 2×1 image: red, green.
        let b = bmp(2, 1, &[255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(&b[0..2], b"BM");
        assert_eq!(b.len(), 54 + 8);
        assert_eq!(&b[54..60], &[0, 0, 255, 0, 255, 0]);
        assert_eq!(&b[60..62], &[0, 0]);
    }

    #[test]
    fn export_and_settings_are_written_by_the_worker() {
        let dir = std::env::temp_dir().join(format!("loopadvisor-io-{}", std::process::id()));
        let settings_path = dir.join("settings.toml");
        let (io, thread) = spawn(Some(settings_path.clone()), None, None, no_wake()).unwrap();
        io.tx.send(IoCmd::SaveSettings(Box::default())).unwrap();
        let out = dir.join("x.txt");
        io.tx
            .send(IoCmd::WriteText {
                path: out.clone(),
                text: "hello".into(),
            })
            .unwrap();
        let ev = io.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(ev, IoEvent::Wrote(out.clone()));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello");
        let s = settings::parse(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(s, Settings::default());
        io.tx.send(IoCmd::Shutdown).unwrap();
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod png_tests {
    use super::*;

    #[test]
    fn a_picture_survives_encoding_and_decoding() {
        let (w, h) = (5usize, 3usize);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i * 17) as u8, (255 - i * 9) as u8, (i * 3) as u8, 255])
            .collect();
        let bytes = encode_png(w, h, &rgba).unwrap();
        assert_eq!(&bytes[..4], &[0x89, b'P', b'N', b'G']);
        let back = decode_png(&bytes).unwrap();
        assert_eq!((back.width, back.height), (w, h));
        assert_eq!(back.rgba, rgba);
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        assert!(decode_png(b"not a picture").is_err());
        assert!(decode_png(&[]).is_err());
        assert!(encode_png(2, 2, &[0; 3]).is_err());
    }
}

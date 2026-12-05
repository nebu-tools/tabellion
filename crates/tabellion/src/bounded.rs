//! Typst evaluation bounded in time and memory.
//!
//! Typst source is a program, and Typst has no way to stop an evaluation
//! from outside. With `--timeout` or `--max-memory`, the command line runs
//! the evaluation in a child process of its own (this same program, with
//! the hidden command `eval-typst`) and stops the child at the limit. The
//! child writes the content as JSON to its standard output; the parent
//! reads it back and writes the document. The memory limit counts the heap
//! the child holds at once, through `tabellion_typst::memory::Counting`;
//! an allocation past it fails, and the child stops.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use nebu_docx::Content;

/// Exit status when the evaluation ran past `--timeout`.
pub const TIMED_OUT: u8 = 4;
/// Exit status when the evaluation needed more than `--max-memory`.
pub const OUT_OF_MEMORY: u8 = 5;

/// The exit status a failure gives; the bounds set their own.
pub static EXIT: AtomicU8 = AtomicU8::new(crate::FAILED);

/// What the parent asks of the child.
#[derive(Debug, Clone, Copy, Default)]
pub struct Bounds {
    pub timeout: Option<Duration>,
    pub max_memory_mb: Option<u64>,
}

impl Bounds {
    pub fn any(&self) -> bool {
        self.timeout.is_some() || self.max_memory_mb.is_some()
    }
}

/// The child's side: evaluates the Typst file within the memory limit and
/// prints the content as JSON, the warnings on standard error.
pub fn child(path: &Path, max_memory_mb: Option<u64>) -> Result<bool, String> {
    if let Some(mb) = max_memory_mb {
        tabellion_typst::memory::limit_more(mb.saturating_mul(1 << 20));
    }
    let input = tabellion_typst::Input::file(path).map_err(|e| e.to_string())?;
    let done = tabellion_typst::convert(&input).map_err(|e| e.to_string())?;
    for w in &done.warnings {
        eprintln!("warning: {w}");
    }
    println!("{}", done.content.to_json());
    Ok(true)
}

/// The parent's side: runs the child on `path` and reads its content, or
/// stops it at a bound.
pub fn content(path: &Path, bounds: Bounds) -> Result<Content, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot run tabellion again: {e}"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("eval-typst").arg(path);
    if let Some(mb) = bounds.max_memory_mb {
        cmd.arg("--max-memory").arg(mb.to_string());
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the Typst evaluation: {e}"))?;
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = r.read_to_end(&mut out);
            out
        })
    };
    let out = drain(Box::new(child.stdout.take().expect("piped")));
    let err = drain(Box::new(child.stderr.take().expect("piped")));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if let Some(limit) = bounds.timeout
            && start.elapsed() >= limit
        {
            let _ = child.kill();
            let _ = child.wait();
            EXIT.store(TIMED_OUT, Ordering::Relaxed);
            return Err(format!(
                "{}: the Typst evaluation ran longer than {} s (--timeout) and was stopped",
                path.display(),
                limit.as_secs_f64()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = out.join().unwrap_or_default();
    let err = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
    if status.success() {
        eprint!("{err}");
        return Content::from_json(&out)
            .map_err(|e| format!("{}: the evaluation's content: {e}", path.display()));
    }
    if err.contains(tabellion_typst::memory::ALLOCATION_FAILED) {
        EXIT.store(OUT_OF_MEMORY, Ordering::Relaxed);
        return Err(format!(
            "{}: the Typst evaluation needed more than {} MB (--max-memory) and was stopped",
            path.display(),
            bounds.max_memory_mb.unwrap_or(0)
        ));
    }
    // The child's own error, which names the file and the place.
    let message = err
        .lines()
        .filter(|l| !l.starts_with("warning: "))
        .map(|l| l.strip_prefix("tabellion: ").unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");
    for w in err.lines().filter(|l| l.starts_with("warning: ")) {
        eprintln!("{w}");
    }
    if status.code() == Some(crate::INTERNAL as i32) || message.is_empty() {
        return Err(format!(
            "{}: the Typst evaluation failed ({status})",
            path.display()
        ));
    }
    Err(message)
}

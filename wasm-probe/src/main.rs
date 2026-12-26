//! The native side: reads `skip<TAB>path` lines on stdin, drops the first `skip` bytes of
//! each file, and prints `path<TAB>profile<TAB>digest` for every profile.

use std::io::{self, BufRead as _, Write as _};

fn main() -> io::Result<()> {
    let malformed = || io::Error::new(io::ErrorKind::InvalidData, "expected skip<TAB>path");
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        let (skip, path) = line.split_once('\t').ok_or_else(malformed)?;
        let skip: usize = skip.parse().map_err(|_| malformed())?;
        let file = std::fs::read(path)?;
        let input = file.get(skip..).unwrap_or_default();
        for profile in 0..wasm_probe::profile_count() {
            let digest = wasm_probe::digest(input, profile);
            writeln!(out, "{path}\t{profile}\t{digest}")?;
        }
    }
    out.flush()
}

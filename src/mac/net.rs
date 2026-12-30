//! Fetching files and checking them, with what every Mac has: /usr/bin/curl (which follows
//! redirects and does https with the system's certificates) and a few lines of SHA-1 and SHA-256.
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::download::{News, STOPPED};

fn curl() -> Command {
    let mut c = Command::new("/usr/bin/curl");
    c.args(["--silent", "--show-error", "--location", "--connect-timeout", "20", "--speed-limit", "1", "--speed-time", "30", "-A", "Dictagram"]);
    c
}

/// Fetches an https address, following redirects; gives the status and the body.
pub fn get(url: &str, most: usize) -> Result<(u32, Vec<u8>), String> {
    let mut child = curl().args(["--write-out", "\n%{http_code}", url]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("No connection ({e})"))?;
    let mut out = Vec::new();
    child.stdout.take().unwrap().take(most as u64 + 16).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() > most + 8 {
        let _ = child.kill();
        return Err("The download is far too large".into());
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let at = out.iter().rposition(|&b| b == b'\n').ok_or_else(|| {
        let mut why = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut why);
        }
        format!("No connection ({})", why.trim())
    })?;
    let code: u32 = String::from_utf8_lossy(&out[at + 1..]).trim().parse().unwrap_or(0);
    out.truncate(at);
    if code == 0 && !status.success() {
        return Err("No connection".into());
    }
    Ok((code, out))
}

/// Appends what the server still has to `part`.
pub fn pull((host, root): (&str, &str), name: &str, part: &Path, stop: &AtomicBool, report: &dyn Fn(News)) -> Result<(), String> {
    let have = std::fs::metadata(part).map_or(0, |m| m.len());
    let url = format!("https://{host}{root}{name}.gz");
    let mut cmd = curl();
    if have > 0 {
        cmd.args(["--header", &format!("Range: bytes={have}-")]);
    }
    // the status comes last, after the bytes: a failed fetch must not be written into the file
    let mut child = cmd.args(["--write-out", "%{http_code}", "--dump-header", "-", &url]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("network error: {e}"))?;
    let mut stdout = child.stdout.take().unwrap();
    // headers come first, up to the blank line
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    let mut status = 0u32;
    loop {
        if stop.load(Relaxed) {
            let _ = child.kill();
            return Err(STOPPED.into());
        }
        if stdout.read(&mut byte).map_err(|e| e.to_string())? == 0 {
            break;
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&head).into_owned();
            // curl follows redirects: each answer has its own header block; the last one counts
            status = text.lines().rev().find_map(|l| l.strip_prefix("HTTP/").and_then(|r| r.split_whitespace().nth(1)).and_then(|c| c.parse().ok())).unwrap_or(0);
            if (300..400).contains(&status) {
                head.clear();
                continue;
            }
            break;
        }
    }
    let mut done = match status {
        206 => have,
        200 => 0,
        416 => {
            let _ = child.kill();
            let _ = std::fs::remove_file(part);
            return Err("the half-finished file was unusable, starting again".into());
        }
        0 => {
            let _ = child.kill();
            let mut why = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = e.read_to_string(&mut why);
            }
            return Err(format!("network error: {}", why.trim()));
        }
        s => {
            let _ = child.kill();
            return Err(format!("server answered {s}"));
        }
    };
    let mut file = std::fs::OpenOptions::new().create(true).write(true).append(done > 0).truncate(done == 0).open(part).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if stop.load(Relaxed) {
            let _ = child.kill();
            return Err(STOPPED.into());
        }
        let read = stdout.read(&mut buf).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        // the last bytes of the output are curl's own status line; it is cut off after the loop
        file.write_all(&buf[..read]).map_err(|e| e.to_string())?;
        done += read as u64;
        report(News::Have(done));
    }
    let ok = child.wait().map_err(|e| e.to_string())?.success();
    // drop the status code curl printed after the body
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    file.set_len(len.saturating_sub(3)).map_err(|e| e.to_string())?;
    if ok {
        Ok(())
    } else {
        let mut why = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut why);
        }
        Err(format!("network error: {}", why.trim()))
    }
}

/// Free bytes on the drive that holds `dir`.
pub fn free_space(dir: &Path) -> Option<u64> {
    let there = dir.ancestors().find(|d| d.is_dir())?;
    let out = Command::new("/bin/df").args(["-k"]).arg(there).output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout).lines().nth(1)?.to_string();
    // Filesystem 1024-blocks Used Available Capacity ...
    let available: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(available * 1024)
}

/// Git's name for a file: the SHA-1 of "blob <length>", a zero byte, then the bytes.
pub fn blob_id(data: &[u8]) -> String {
    let mut all = format!("blob {}\0", data.len()).into_bytes();
    all.extend_from_slice(data);
    hex(&sha1(&all))
}

pub fn sha256(data: &[u8]) -> String {
    hex(&sha256_bytes(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The padded message: the data, a 1 bit, zeros, and the length in bits.
fn padded(data: &[u8]) -> Vec<u8> {
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    m
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for block in padded(data).chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, c) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (o, x) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&x.to_be_bytes());
    }
    out
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    for block in padded(data).chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, c) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (o, x) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&x.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_the_known_answers() {
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256(&[b'a'; 1000]), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
        // git: `printf 'hello' | git hash-object --stdin`
        assert_eq!(blob_id(b"hello"), "b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0");
    }

    #[test]
    fn free_space_is_found() {
        assert!(free_space(Path::new("/tmp/does/not/exist")).is_some_and(|n| n > 0));
    }
}

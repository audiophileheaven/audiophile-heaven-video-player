// SPDX-License-Identifier: GPL-3.0-or-later
//! What the comb lines look like to us:  comb-look FILE [FROM [PICTURES]]
//! (EVERY=2: every two seconds; ALL=1: each pair's numbers)
//! (frames through the program ffmpeg; the player reads them itself)

use std::io::Read;
use std::process::{Command, Stdio};

use ah_comb::{LOOK_MOST, Look, Plane};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let file = &a[0];
    let from: f64 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    // (0: as many as a look of the player's takes)
    let n: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let probe = |what: &str| {
        let o = Command::new("ffprobe").args(["-v", "error", "-select_streams", "v:0", "-show_entries", what, "-of", "csv=p=0", file]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().trim_end_matches(',').split(',').map(|v| v.parse::<f64>().unwrap_or(0.0)).collect::<Vec<_>>()
    };
    let size = probe("stream=width,height");
    let (w, h) = (size[0] as usize, size[1] as usize);
    let long = probe("format=duration")[0];
    // `EVERY=2`: a look every two seconds, to the end
    let every: Option<f64> = std::env::var("EVERY").ok().and_then(|s| s.parse().ok());
    let mut at = from;
    loop {
        one(file, at, n, w, h);
        let Some(e) = every else { break };
        at += e;
        if at + 1.0 > long {
            break;
        }
    }
}

fn one(file: &str, from: f64, n: usize, w: usize, h: usize) {
    let most = if n == 0 { LOOK_MOST } else { n };
    let mut c = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "quiet", "-ss", &from.to_string(), "-i", file, "-an", "-frames:v", &most.to_string(), "-pix_fmt", "gray", "-f", "rawvideo", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = c.stdout.take().unwrap();
    let mut buf = vec![0u8; w * h];
    let mut look = Look::default();
    while pipe.read_exact(&mut buf).is_ok() {
        look.add(Plane { data: &buf, width: w, height: h, stride: w, columns: 1 });
        if n == 0 && look.enough() {
            break;
        }
    }
    let _ = c.kill();
    let _ = c.wait();
    if std::env::var_os("ALL").is_some() {
        for (i, s) in look.seen().iter().enumerate() {
            println!("{i:3}  own {:8.2}  top next {:8.2}  bottom next {:8.2}", s.own, s.top_next, s.bottom_next);
        }
    }
    let name = file.rsplit('/').next().unwrap();
    println!("{from:7.1} s  {:2} pictures  {}  {name}", look.seen().len() + 1, look.judge().map_or("can't tell".into(), |k| format!("{k:?}")));
}

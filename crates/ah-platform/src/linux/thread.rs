// SPDX-License-Identifier: MPL-2.0
use std::io;
use std::time::Duration;

use crate::thread::{Background, Usage};

pub fn background(how: Background) -> crate::Result<()> {
    let (nice, disk) = match how {
        Background::Processor => (10, false),
        Background::Work => (10, true),
        Background::Idle => (15, true),
    };
    let mut refused = None;
    // SAFETY: plain system calls about the calling thread (who = 0 is the thread on Linux, not the process).
    unsafe {
        if disk {
            const WHO_PROCESS: libc::c_long = 1;
            const CLASS_IDLE: libc::c_long = 3;
            if libc::syscall(libc::SYS_ioprio_set, WHO_PROCESS, 0 as libc::c_long, CLASS_IDLE << 13) != 0 {
                refused = Some(io::Error::last_os_error());
            }
        }
        *libc::__errno_location() = 0;
        let now = libc::getpriority(libc::PRIO_PROCESS, 0);
        // (already further back: asking for less would be refused)
        if (now < nice || *libc::__errno_location() != 0) && libc::setpriority(libc::PRIO_PROCESS, 0, nice) != 0 {
            refused = Some(io::Error::last_os_error());
        }
    }
    refused.map_or(Ok(()), |e| Err(e.into()))
}

pub fn usage() -> crate::Result<Usage> {
    // SAFETY: plain questions about the calling thread, into zeroed structs.
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) != 0 || libc::getrusage(libc::RUSAGE_THREAD, &mut ru) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Usage { cpu: Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32), waited: ru.ru_nvcsw as u64, preempted: ru.ru_nivcsw as u64 })
    }
}

pub fn all() -> crate::Result<Vec<(String, Duration)>> {
    // SAFETY: a plain question.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let mut v = Vec::new();
    for t in std::fs::read_dir("/proc/self/task")?.flatten() {
        // (a thread that ends meanwhile is left out)
        let Ok(stat) = std::fs::read(t.path().join("stat")) else { continue };
        let stat = String::from_utf8_lossy(&stat);
        // number (name) state ...: a name can hold brackets and spaces itself
        let (Some(from), Some(to)) = (stat.find('('), stat.rfind(')')) else { continue };
        let f: Vec<&str> = stat[to + 1..].split_whitespace().collect();
        let used = |i: usize| f.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        // utime and stime, the 14th and 15th of all
        v.push((stat[from + 1..to].to_string(), Duration::from_secs_f64((used(11) + used(12)) as f64 / ticks)));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use crate::thread::*;

    /// This thread's nice value and disk class as the kernel has them.
    fn now() -> (i32, i64) {
        // SAFETY: plain questions about the calling thread.
        unsafe { (libc::getpriority(libc::PRIO_PROCESS, 0), libc::syscall(libc::SYS_ioprio_get, 1 as libc::c_long, 0 as libc::c_long) >> 13) }
    }

    #[test]
    fn only_the_thread_that_asks() {
        let before = now();
        for (how, nice, class) in [(Background::Processor, 10, before.1), (Background::Work, 10, 3), (Background::Idle, 15, 3)] {
            let (got, child) = std::thread::spawn(move || {
                background(how).unwrap();
                (now(), std::thread::spawn(now).join().unwrap())
            })
            .join()
            .unwrap();
            assert_eq!(got, (nice.max(before.0), class), "{how:?}");
            assert_eq!(child, got, "a thread it starts goes with it");
            assert_eq!(now(), before, "the others stay");
        }
    }

    #[test]
    fn a_thread_further_back_stays_there() {
        std::thread::spawn(|| {
            background(Background::Idle).unwrap();
            background(Background::Work).unwrap();
            assert!(now().0 >= 15);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn processor_time() {
        let a = usage().unwrap();
        let mut x = 1u64;
        while usage().unwrap().cpu - a.cpu < std::time::Duration::from_millis(30) {
            x = std::hint::black_box(x.wrapping_mul(3));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = usage().unwrap();
        assert!(b.waited > a.waited, "the sleep is a wait");
        assert!(b.cpu - a.cpu < std::time::Duration::from_millis(45), "a sleep takes no processor time");
        let odd = "a (b) c";
        let t = std::thread::Builder::new().name(odd.into()).spawn(|| all().unwrap()).unwrap().join().unwrap();
        assert!(t.iter().any(|(n, _)| n == odd), "{t:?}");
    }
}

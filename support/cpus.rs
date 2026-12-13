//! Used by the native stress tests and the latency example.
//! Pin to distinct *allowed logical CPUs*, not assumed physical core IDs.

#[cfg(target_os = "linux")]
pub fn pin(worker: usize) -> usize {
    use libc::{
        CPU_ISSET, CPU_SET, CPU_SETSIZE, CPU_ZERO, cpu_set_t, sched_getaffinity, sched_getcpu,
        sched_setaffinity,
    };
    use std::{
        io::Error,
        mem::{size_of, zeroed},
    };

    // SAFETY: cpu_set_t is a bit mask, valid when zeroed. The kernel reads
    // or writes at most the supplied buffer size. PID zero means this thread.
    unsafe {
        let mut mask: cpu_set_t = zeroed();
        let size = size_of::<cpu_set_t>();
        assert_eq!(
            sched_getaffinity(0, size, &mut mask),
            0,
            "{}",
            Error::last_os_error()
        );
        let allowed: Vec<_> = (0..CPU_SETSIZE as usize)
            .filter(|&id| CPU_ISSET(id, &mask))
            .collect();
        assert!(allowed.len() >= 2, "need two CPUs: {allowed:?}");
        let cpu = allowed[worker];
        CPU_ZERO(&mut mask);
        CPU_SET(cpu, &mut mask);
        assert_eq!(
            sched_setaffinity(0, size, &mask),
            0,
            "{}",
            Error::last_os_error()
        );
        assert_eq!(sched_getcpu(), cpu as i32);
        println!(
            "{} CPUs allowed; worker {worker} on CPU {cpu}",
            allowed.len()
        );
        cpu
    }
}

#[cfg(target_os = "windows")]
pub fn pin(worker: usize) -> usize {
    use std::io::Error;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessorNumber, GetCurrentThread, GetProcessAffinityMask,
        SetThreadAffinityMask,
    };

    // SAFETY: valid pseudo-handles, writable output masks. The chosen bit is
    // in this process's allowed set. This job requires a single processor group.
    unsafe {
        let (mut allowed, mut system) = (0, 0);
        assert_ne!(
            GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system),
            0,
            "{}",
            Error::last_os_error()
        );
        assert!(
            allowed.count_ones() >= 2,
            "need two CPUs in one processor group"
        );
        let cpu = (0..usize::BITS)
            .filter(|bit| allowed & (1usize << bit) != 0)
            .nth(worker)
            .unwrap();
        assert_ne!(
            SetThreadAffinityMask(GetCurrentThread(), 1usize << cpu),
            0,
            "{}",
            Error::last_os_error()
        );
        assert_eq!(GetCurrentProcessorNumber(), cpu);
        println!(
            "{} CPUs allowed; worker {worker} on CPU {cpu}",
            allowed.count_ones()
        );
        cpu as usize
    }
}

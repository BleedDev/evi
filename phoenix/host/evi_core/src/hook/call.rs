//! Sending one call of Phoenix's to Evi, while all others of the same function go on as they are.
//!
//! Only how far away the call goes changes, 4 bytes in the middle of it: through a pointer in a page of
//! Evi's near Phoenix's program, or straight to a stub there.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::patch::{changing, page_near, protect, put_two, read_again};
use crate::scan::Image;

const PAGE: usize = 0x1000;
/// The most one stub takes, with the pointer to it
const ROOM: usize = 64;

/// A call to send elsewhere
pub(crate) struct Redirect {
    pub(crate) at: usize,
    /// What it calls
    pub(crate) target: usize,
    /// Machine code of Evi's that goes there instead
    pub(crate) stub: Vec<u8>,
}

/// Where the distance is in the call at `at`, if that calls `target`
pub(crate) fn fits(img: &Image, at: usize, target: usize) -> Result<usize, String> {
    let wrong = || format!("hook: the call at {:#x} isn't of {:#x}", at - img.base, target - img.base);
    if img.goes_to(at) != Some(target) {
        return Err(wrong());
    }
    match unsafe { img.bytes_at(at, 2) } {
        Some([0xe8, _]) => Ok(at + 1),
        Some([0xff, 0x15]) => Ok(at + 2),
        _ => Err(wrong()),
    }
}

/// Changes the call's distance while others may be on their way through it
unsafe fn change(at: usize, field: usize, distance: i32) -> Result<(), String> {
    protect(field, 4, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC)?;
    if field % 64 <= 60 {
        // Within what processors read at once: nobody sees half of it
        std::arch::asm!("mov dword ptr [{}], {:e}", in(reg) field, in(reg) distance, options(nostack, preserves_flags));
    } else {
        // Whoever comes is held by a jump to itself, and who was in it has time to leave
        let first = (at as *const [u8; 2]).read();
        put_two(at, [0xeb, 0xfe]);
        read_again();
        std::thread::sleep(Duration::from_micros(500));
        let whole = distance.to_le_bytes();
        let skip = at + 2 - field;
        for (i, b) in whole.iter().enumerate().skip(skip) {
            std::sync::atomic::AtomicU8::from_ptr((field + i) as *mut u8).store(*b, Ordering::SeqCst);
        }
        read_again();
        put_two(at, if skip == 1 { [first[0], whole[0]] } else { first });
    }
    read_again();
    protect(field, 4, libc::PROT_READ | libc::PROT_EXEC)
}

/// Sends each of `calls` to its stub, all or none of them
pub(crate) unsafe fn redirect(img: &Image, calls: &[Redirect]) -> Result<(), String> {
    if calls.is_empty() {
        return Ok(());
    }
    if calls.len() > PAGE / ROOM || calls.iter().any(|c| c.stub.len() > ROOM - 8) {
        return Err("hook: too much for one page".into());
    }
    // (a hook by code in the same page would close it on this one)
    let _one_at_a_time = changing();
    let fields = calls.iter().map(|c| fits(img, c.at, c.target)).collect::<Result<Vec<_>, _>>()?;
    let page = page_near(img)?;
    let mut distances = Vec::new();
    for (i, (c, field)) in calls.iter().zip(&fields).enumerate() {
        let cell = page + i * ROOM;
        let stub = cell + 8;
        (cell as *mut usize).write(stub);
        (stub as *mut u8).copy_from_nonoverlapping(c.stub.as_ptr(), c.stub.len());
        let to = if field - c.at == 1 { stub } else { cell };
        // (page_near only gives what's within reach)
        distances.push(to.wrapping_sub(field + 4) as isize as i32);
    }
    protect(page, PAGE, libc::PROT_READ | libc::PROT_EXEC)?;
    let before: Vec<i32> = fields.iter().map(|&f| (f as *const i32).read_unaligned()).collect();
    for i in 0..calls.len() {
        if let Err(e) = change(calls[i].at, fields[i], distances[i]) {
            for k in 0..=i {
                let _ = change(calls[k].at, fields[k], before[k]);
            }
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TIMES: AtomicU32 = AtomicU32::new(0);

    #[inline(never)]
    extern "C" fn adds(a: usize, b: usize) -> usize {
        a + b
    }
    static ADDS: extern "C" fn(usize, usize) -> usize = adds;

    // One call through a pointer and one straight, each with something kept in the frame and in a
    // register that Evi's function asks for; the last one across what processors read at once
    std::arch::global_asm!(
        ".pushsection .text.evi_calls, \"ax\"",
        // (the compiler may put this and what uses it in different files)
        ".globl evi_calls, evi_call_pointer, evi_call_straight",
        ".p2align 6",
        ".globl evi_calls, evi_call_pointer, evi_call_straight",
        "evi_calls:",
        ".cfi_startproc",
        "push rbx",
        "sub rsp, 32",
        "mov qword ptr [rsp + 16], 700",
        "mov ebx, 5000",
        "evi_call_pointer:",
        "call [rip + {pointer}]",
        "mov rdi, rax",
        "mov esi, 1",
        ".p2align 6",
        ".skip 61, 0x90",
        "evi_call_straight:",
        "call {adds}",
        "add rsp, 32",
        "pop rbx",
        "ret",
        ".cfi_endproc",
        ".popsection",
        pointer = sym ADDS,
        adds = sym adds,
    );
    extern "C" {
        fn evi_calls(a: usize, b: usize) -> usize;
        fn evi_call_pointer();
        fn evi_call_straight();
    }

    extern "C" fn instead(a: usize, b: usize, kept: usize, register: usize) -> usize {
        TIMES.fetch_add(1, Ordering::Relaxed);
        adds(a, b) + kept + register
    }

    #[test]
    fn calls_go_to_evi_with_what_their_function_keeps() {
        use crate::native_ui::{Arg, Extra, Site};
        use iced_x86::Register;
        let img = unsafe { Image::current() }.unwrap();
        let target = adds as *const () as usize;
        assert_eq!(unsafe { evi_calls(2, 3) }, 6);
        let sites = [evi_call_pointer as *const () as usize, evi_call_straight as *const () as usize].map(|at| {
            Site::with(at, target, instead as *const (), vec![Extra::Value(Arg::Third, 16), Extra::Register(Arg::Fourth, Register::RBX)])
        });
        assert_eq!((sites[1].at + 1) % 64, 62);
        let wrong = [Redirect { at: sites[0].at, target: target + 1, stub: Vec::new() }];
        assert!(unsafe { redirect(&img, &wrong) }.is_err());
        // Others go through all the time
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let others: Vec<_> = (0..3)
                .map(|_| {
                    s.spawn(|| {
                        while !stop.load(Ordering::Relaxed) {
                            assert!([6, 5706, 11406].contains(&unsafe { evi_calls(2, 3) }));
                        }
                    })
                })
                .collect();
            std::thread::sleep(Duration::from_millis(5));
            unsafe { redirect(&img, &sites.each_ref().map(|s| s.redirect())) }.unwrap();
            std::thread::sleep(Duration::from_millis(5));
            stop.store(true, Ordering::Relaxed);
            others.into_iter().for_each(|o| o.join().unwrap());
        });
        assert_eq!(unsafe { evi_calls(2, 3) }, 6 + 2 * 5700);
        assert!(TIMES.load(Ordering::Relaxed) >= 2);
        assert!(fits(&img, sites[0].at, target).is_err());
    }
}

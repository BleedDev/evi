//! A hook by changing the first bytes of the function itself (Linux; Windows: code.rs), for functions
//! that are also called directly, past any pointer (got.rs), and for places inside a function.
//!
//! The bytes become a jump to a page of Evi's near Phoenix's program. It has the way on to Evi's
//! function, and the instructions the jump took the place of, followed by a jump to the rest.
//!
//! Phoenix's threads run meanwhile, and one can be anywhere in those instructions. So where it can, only
//! the very first byte changes, to a jump's: the four after it stay as they are and say how far it goes,
//! and Evi's page is put there. Who was past the first instruction goes on as if nothing happened.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use iced_x86::{BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionBlock};

use crate::scan::Image;

/// `jmp rel32`
const JUMP: usize = 5;
const PAGE: usize = 0x1000;
/// Where the original's first instructions are, from the way to Evi's function
const ORIGINAL: usize = 16;
/// More than both take
const ROOM: usize = 128;

/// One at a time: two places can share a page, which one hook would close on the other. And the places
/// that were changed
static CHANGED: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Held by whoever opens a page of Phoenix's code
pub(super) fn changing() -> std::sync::MutexGuard<'static, Vec<(usize, usize)>> {
    CHANGED.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a jump takes the place of: whole instructions
struct Head {
    instructions: Vec<Instruction>,
    bytes: Vec<u8>,
}

/// Reads what a jump at `at` would replace. Refused where it could send Phoenix wrong: `at` isn't an
/// instruction's start, the function ends too soon, a call is in there (it would return into the jump),
/// or the function jumps back into it
fn head(img: &Image, at: usize) -> Result<Head, String> {
    let (start, end) = img.function_bounds(at).ok_or("hook: it isn't in a function")?;
    let code = unsafe { img.bytes_at(start, end - start) }.ok_or("hook: its code isn't there")?;
    let (mut instructions, mut len, mut inside) = (Vec::new(), 0, Vec::new());
    for i in Decoder::with_ip(64, code, start as u64, DecoderOptions::NONE) {
        let ip = i.ip() as usize;
        if ip >= at && len < JUMP {
            if i.is_invalid() || (ip != at && len == 0) {
                return Err("hook: no instruction starts there".into());
            }
            if matches!(i.flow_control(), FlowControl::Call | FlowControl::IndirectCall | FlowControl::Interrupt | FlowControl::Exception | FlowControl::XbeginXabortXend) {
                return Err("hook: it starts with a call".into());
            }
            len += i.len();
            let ends = matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch);
            if ends && len < JUMP {
                return Err("hook: it's too short".into());
            }
            instructions.push(i);
        }
        if matches!(i.flow_control(), FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch) {
            inside.push(i.near_branch_target() as usize);
        }
    }
    if len < JUMP {
        return Err("hook: it's too short".into());
    }
    // To its very start is fine: that's a new round, and goes through the hook as a call would
    if inside.iter().any(|&t| t > at && t < at + len) {
        return Err("hook: it jumps back to its first instructions".into());
    }
    Ok(Head { instructions, bytes: code[at - start..at - start + len].to_vec() })
}

/// Whether a hook at `at` could go in by changing its code
pub(crate) fn fits(img: &Image, at: usize) -> Result<(), String> {
    head(img, at).map(|_| ())
}

/// Places for Evi's pages below the program (its heap grows above it), the nearest first
fn below(img: &Image) -> impl Iterator<Item = usize> {
    let base = img.base & !0xffff;
    (1..0x4000).map_while(move |k: usize| base.checked_sub(k * 0x10000))
}

/// An empty page of Evi's that all of the program can reach
pub(super) unsafe fn page_near(img: &Image) -> Result<usize, String> {
    below(img).find_map(|e| Some(room(img, e)?.0)).ok_or_else(|| "hook: no room near Phoenix's program".into())
}

/// Empty pages with `ROOM` at `at`, if nothing is there and all of the program can be reached from it
unsafe fn room(img: &Image, at: usize) -> Option<(usize, usize)> {
    const REACH: usize = i32::MAX as usize - 0x1000;
    let (from, end) = (at & !(PAGE - 1), (at + ROOM).next_multiple_of(PAGE));
    let (first, last) = (img.base, img.base + img.size());
    if from == 0 || end.abs_diff(first) > REACH || from.abs_diff(last) > REACH {
        return None;
    }
    let p = libc::mmap(from as *mut _, end - from, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE, -1, 0);
    if p == libc::MAP_FAILED {
        return None;
    }
    if p as usize != from {
        // An old kernel takes the place as a wish
        libc::munmap(p, end - from);
        return None;
    }
    Some((from, end - from))
}

pub(super) unsafe fn protect(at: usize, len: usize, how: i32) -> Result<(), String> {
    let from = at & !(PAGE - 1);
    match libc::mprotect(from as *mut _, (at + len).next_multiple_of(PAGE) - from, how) {
        0 => Ok(()),
        _ => Err(format!("hook: {}", std::io::Error::last_os_error())),
    }
}

/// Every processor forgets the instructions it read ahead (kernels before 4.16 can't be asked to)
pub(super) unsafe fn read_again() {
    const REGISTER: i32 = 1 << 6;
    const SYNC_CORE: i32 = 1 << 5;
    libc::syscall(libc::SYS_membarrier, REGISTER, 0, 0);
    libc::syscall(libc::SYS_membarrier, SYNC_CORE, 0, 0);
}

pub(super) unsafe fn put_two(at: usize, b: [u8; 2]) {
    std::arch::asm!("mov word ptr [{}], {:x}", in(reg) at, in(reg) u16::from_le_bytes(b), options(nostack, preserves_flags));
}

/// Writes a jump of which more than the first byte changes. Whoever comes meanwhile is held by a jump to
/// itself, and who was in there has time to leave. (Not one that was right between two instructions one
/// byte in, at that very moment: that's why it's the second choice.)
unsafe fn put(at: usize, jump: [u8; JUMP]) {
    put_two(at, [0xeb, 0xfe]);
    read_again();
    std::thread::sleep(Duration::from_micros(500));
    for (i, b) in jump.iter().enumerate().skip(2) {
        AtomicU8::from_ptr((at + i) as *mut u8).store(*b, Ordering::SeqCst);
    }
    read_again();
    put_two(at, [jump[0], jump[1]]);
    read_again();
}

/// Puts `hook` in front of what's at `at`, a function's start or an instruction inside one. `keep` gets
/// the original's new address before the first call can come. Failing leaves Phoenix as it was
unsafe fn change(img: &Image, at: usize, hook: usize, keep: impl FnOnce(usize) -> Result<(), String>) -> Result<(), String> {
    let mut changed = changing();
    if changed.iter().any(|&(a, n)| at < a + n && a < at + JUMP) {
        return Err("hook: there's one already".into());
    }
    let mut head = head(img, at)?;
    let len = head.bytes.len();
    // Where the jump goes if only its first byte is new
    let next = at + JUMP;
    let same = i32::from_le_bytes([head.bytes[1], head.bytes[2], head.bytes[3], head.bytes[4]]);
    let same = next.wrapping_add_signed(same as isize);
    // Else below the program
    let (entry, (page, size)) = std::iter::once(same).chain(below(img)).find_map(|e| Some((e, room(img, e)?))).ok_or("hook: no room near Phoenix's program")?;
    let done = (|| {
        let back = Instruction::with_branch(Code::Jmp_rel32_64, (at + len) as u64).map_err(|e| format!("hook: {e}"))?;
        head.instructions.push(back);
        // (distances in them count from where they are: written anew for the new place)
        let original = entry + ORIGINAL;
        let moved = BlockEncoder::encode(64, InstructionBlock::new(&head.instructions, original as u64), BlockEncoderOptions::NONE).map_err(|e| format!("hook: {e}"))?.code_buffer;
        if ORIGINAL + moved.len() > ROOM {
            return Err("hook: its first instructions are too long".into());
        }
        // `jmp [rip]` and the address it goes to
        let p = entry as *mut u8;
        p.copy_from_nonoverlapping([0xff, 0x25, 0, 0, 0, 0].as_ptr(), 6);
        (p.add(6) as *mut usize).write_unaligned(hook);
        p.add(ORIGINAL).copy_from_nonoverlapping(moved.as_ptr(), moved.len());
        protect(page, size, libc::PROT_READ | libc::PROT_EXEC)?;
        let distance = i32::try_from(entry as isize - next as isize).map_err(|_| "hook: too far from Phoenix's program")?;
        let mut jump = [0xe9; JUMP];
        jump[1..].copy_from_slice(&distance.to_le_bytes());
        // Before anything of Phoenix's changes: whether its code may be written to at all
        protect(at, JUMP, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC)?;
        let kept = keep(original);
        if kept.is_ok() {
            if entry == same {
                AtomicU8::from_ptr(at as *mut u8).store(jump[0], Ordering::SeqCst);
                read_again();
            } else {
                put(at, jump);
            }
            changed.push((at, len));
        }
        if let Err(e) = protect(at, JUMP, libc::PROT_READ | libc::PROT_EXEC) {
            crate::log(&format!("{e}: {:#x} stays writable", at - img.base));
        }
        kept
    })();
    if done.is_err() {
        libc::munmap(page as *mut _, size);
    }
    done
}

/// As got.rs' `install`, for a function that is called directly: the original's first instructions are
/// elsewhere then, and that's what `kept` calls
pub unsafe fn install<F: Copy>(kept: &OnceLock<F>, img: &Image, target: usize, hook: F) -> Result<(), String> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    if img.function_start(target) != Some(target) {
        return Err("hook: no function starts there".into());
    }
    change(img, target, std::mem::transmute_copy(&hook), |original| kept.set(std::mem::transmute_copy(&original)).map_err(|_| "hook: already in".into()))
}

/// The same for a stub in machine code, which finds what it took the place of in `original` and jumps
/// there when it's done. `at` can be any instruction of a function; the stub then has to leave every
/// register and flag it doesn't mean to change as it was
pub(crate) unsafe fn install_raw(original: *mut usize, img: &Image, at: usize, stub: usize) -> Result<(), String> {
    change(img, at, stub, |address| {
        std::sync::atomic::AtomicUsize::from_ptr(original).store(address, Ordering::SeqCst);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use super::*;

    type Add = extern "C" fn(usize) -> usize;

    static BASE: AtomicUsize = AtomicUsize::new(100);

    // Written out, so that they start as Phoenix's functions can: with something read from beside the
    // code, or a jump that's too short to reach from elsewhere
    macro_rules! starts {
        ($($name:ident $body:literal)*) => { $(
            #[unsafe(naked)]
            extern "C" fn $name(_n: usize) -> usize {
                std::arch::naked_asm!(".cfi_startproc", $body, ".cfi_endproc", base = sym BASE)
            }
        )* };
    }
    starts! {
        reads_beside "mov rax, [rip + {base}]; test rdi, rdi; je 2f; add rax, rdi; 2: ret"
        jumps_soon "test edi, edi; je 2f; mov rax, [rip + {base}]; add rax, rdi; ret; 2: mov eax, 7; ret"
        calls_first "call 2f; 2: pop rax; mov rax, [rip + {base}]; ret"
        too_short "mov eax, edi; ret; mov rax, [rip + {base}]; ret"
        comes_back "xor eax, eax; 2: inc eax; dec edi; jne 2b; add rax, [rip + {base}]; ret"
        in_the_middle "mov rax, [rip + {base}]; add rax, rdi; add rax, rdi; add rax, rdi; ret"
    }

    fn flags(at: usize) -> String {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let line = maps.lines().find(|l| {
            let (from, to) = l.split(' ').next().unwrap().split_once('-').unwrap();
            (usize::from_str_radix(from, 16).unwrap()..usize::from_str_radix(to, 16).unwrap()).contains(&at)
        });
        line.unwrap().split(' ').nth(1).unwrap().into()
    }

    fn image() -> Image {
        unsafe { Image::current() }.unwrap()
    }

    #[test]
    fn the_original_works_from_elsewhere() {
        static BESIDE: OnceLock<Add> = OnceLock::new();
        static SOON: OnceLock<Add> = OnceLock::new();
        extern "C" fn beside(n: usize) -> usize {
            BESIDE.get().unwrap()(n) * 2
        }
        extern "C" fn soon(n: usize) -> usize {
            SOON.get().unwrap()(n) * 3
        }
        let img = image();
        assert_eq!((reads_beside(5), reads_beside(0), jumps_soon(5), jumps_soon(0)), (105, 100, 105, 7));
        unsafe {
            install(&BESIDE, &img, reads_beside as *const () as usize, beside as Add).unwrap();
            install(&SOON, &img, jumps_soon as *const () as usize, soon as Add).unwrap();
        }
        assert_eq!((reads_beside(5), reads_beside(0), jumps_soon(5), jumps_soon(0)), (210, 200, 315, 21));
        // Nothing can be written to and run at once
        // (another test's hook can have the page open)
        let one_at_a_time = changing();
        assert_eq!(flags(reads_beside as *const () as usize), "r-xp");
        assert_eq!(flags(*BESIDE.get().unwrap() as usize), "r-xp");
        drop(one_at_a_time);
        static AGAIN: OnceLock<Add> = OnceLock::new();
        assert!(unsafe { install(&AGAIN, &img, reads_beside as *const () as usize, beside as Add) }.is_err());
        assert!(AGAIN.get().is_none());
        assert_eq!(reads_beside(5), 210);
    }

    #[test]
    fn what_would_go_wrong_stays_out() {
        static NEVER: OnceLock<Add> = OnceLock::new();
        extern "C" fn never(_: usize) -> usize {
            0
        }
        let img = image();
        for (f, why) in [(calls_first as Add, "a call"), (too_short, "too short"), (comes_back, "jumps back")] {
            let before = f(3);
            let e = unsafe { install(&NEVER, &img, f as usize, never as Add) }.unwrap_err();
            assert!(e.contains(why), "{e}");
            assert_eq!(f(3), before);
        }
        let inside = in_the_middle as *const () as usize + 1;
        assert!(unsafe { install(&NEVER, &img, inside, never as Add) }.unwrap_err().contains("no function"));
        assert!(fits(&img, inside).unwrap_err().contains("no instruction"));
        assert!(NEVER.get().is_none());
    }

    #[test]
    fn a_stub_goes_between_two_instructions() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        #[unsafe(naked)]
        unsafe extern "C" fn stub() {
            std::arch::naked_asm!("add rax, 1000", "jmp [rip + {next}]", next = sym NEXT)
        }
        assert_eq!(in_the_middle(1), 103);
        // (after `mov rax, [rip + ..]`, 7 bytes)
        unsafe { install_raw(NEXT.as_ptr(), &image(), in_the_middle as *const () as usize + 7, stub as *const () as usize) }.unwrap();
        assert_eq!(in_the_middle(1), 1103);
    }

    // Functions that start at each distance from a whole 16 bytes, and across 64 (what a processor
    // reads at once), and a table of them. Far apart: each one's jump leads to a page of its own
    std::arch::global_asm!(
        r#"
        .pushsection .data.rel.ro.evi_starts, "aw"
        .p2align 3
        .globl evi_starts
        evi_starts:
        .popsection
        .pushsection .text.evi_starts, "ax"
        .irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 60, 61, 62, 63
        .p2align 13
        .skip \n, 0x90
        evi_start_\n:
        .cfi_startproc
        push rbp
        mov rbp, rsp
        push rbx
        mov ebx, 3
        lea rax, [rdi + rbx]
        pop rbx
        pop rbp
        ret
        .cfi_endproc
        .pushsection .data.rel.ro.evi_starts, "aw"
        .quad evi_start_\n
        .popsection
        .endr
        .popsection
        "#
    );
    const STARTS: usize = 20;
    extern "C" {
        #[link_name = "evi_starts"]
        static ALL: [Add; STARTS];
    }

    /// Goes in while others are inside all the time
    #[test]
    fn nobody_sees_half_a_hook() {
        static KEPT: [OnceLock<Add>; STARTS] = [const { OnceLock::new() }; STARTS];
        static STOP: AtomicBool = AtomicBool::new(false);
        static BEFORE: AtomicUsize = AtomicUsize::new(0);
        static AFTER: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn hook<const N: usize>(n: usize) -> usize {
            KEPT[N].get().unwrap()(n) + 1000
        }
        macro_rules! hooks {
            ($($n:literal)*) => { [$(hook::<$n> as Add),*] };
        }
        let hooks: [Add; STARTS] = hooks! { 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 };
        let img = image();
        for (i, hook) in hooks.into_iter().enumerate() {
            let f = unsafe { std::ptr::read_volatile(&raw const ALL[i]) };
            STOP.store(false, Ordering::SeqCst);
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(move || {
                        while !STOP.load(Ordering::Relaxed) {
                            match f(4) {
                                7 => &BEFORE,
                                1007 => &AFTER,
                                other => panic!("{other}"),
                            }
                            .fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
                // (on a busy PC they can take a while to start)
                let more = |n: &AtomicUsize| {
                    let (from, since) = (n.load(Ordering::Relaxed), std::time::Instant::now());
                    while n.load(Ordering::Relaxed) < from + 10_000 && since.elapsed() < Duration::from_secs(20) {
                        std::thread::yield_now();
                    }
                    n.load(Ordering::Relaxed) >= from + 10_000
                };
                let before = more(&BEFORE);
                let done = unsafe { install(&KEPT[i], &img, f as usize, hook) };
                let after = done.is_ok() && more(&AFTER);
                STOP.store(true, Ordering::SeqCst);
                assert_eq!(done, Ok(()));
                assert!(before && after);
                assert_eq!(f(4), 1007);
                // The first byte is all that changed
                assert_eq!(unsafe { std::slice::from_raw_parts(f as *const u8, 6) }, [0xe9, 0x48, 0x89, 0xe5, 0x53, 0xbb]);
            });
        }
    }
}

use super::*;

#[test]
fn what_cant_be_moved_is_refused() {
    let f = 0x10_0000;
    // stp x22, x21, [sp, #-0x30]!; sub sp, sp, #0x20; nop; paciasp: as they are
    for w in [0xa9bd_57f6, 0xd100_83ff, 0xd503_201f, 0xd503_233f] {
        assert_eq!(moved(w, f).unwrap(), [w]);
    }
    for (w, why) in [
        (0x9400_0010u32, "a call"),       // bl
        (0xd65f_03c0, "too short"),       // ret
        (0xd61f_0100, "too short"),       // br x8
        (0x5800_0040, "beside its code"), // ldr x0, [pc, #8]
        (0xd420_0020, "as a function"),   // brk
        (0xd400_1001, "as a function"),   // svc
        (0, "as a function"),
        (0xaa00_03f0, "register"),        // mov x16, x0
    ] {
        assert!(moved(w, f).unwrap_err().contains(why), "{w:#x}");
    }
    // adrp x8, 3 pages on; b.eq 0x40 on; tbz w1, #3, 8 back
    assert_eq!(moved(0xf000_0008, f + 4).unwrap(), [0x5800_0048, 0x1400_0003, 0x10_3000, 0]);
    assert_eq!(moved(0x5400_0200, f).unwrap(), [0x5400_0040, 0x1400_0005, ON[0], ON[1], 0x10_0040, 0]);
    assert_eq!(moved(0x361f_ffc1, f).unwrap(), [0x3618_0041, 0x1400_0005, ON[0], ON[1], 0xf_fff8, 0]);
    // b into the function's start, from two on
    assert_eq!((back_to(0x17ff_fffe, f + 8), back_to(0x54ff_ffc0, f + 8), back_to(0xb4ff_ffc0, f + 8), back_to(0x9400_0000, f)), (Some(f), Some(f), Some(f), None));
}

/// With real code, where there's a processor for it
#[cfg(target_arch = "aarch64")]
mod real {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::super::*;

    type Add = extern "C" fn(usize) -> usize;

    /// A name as the system's assembler has it
    #[cfg(target_os = "macos")]
    macro_rules! symbol {
        () => {
            "_evi_hook_tests"
        };
    }
    #[cfg(not(target_os = "macos"))]
    macro_rules! symbol {
        () => {
            "evi_hook_tests"
        };
    }

    /// How far apart they start; what's left is filled with zeros, as between Phoenix's
    const SLOT: usize = 128;
    macro_rules! functions {
        ($($name:ident $body:literal)*) => {
            std::arch::global_asm!(
                ".text", concat!(".globl ", symbol!()), ".p2align 14, 0", concat!(symbol!(), ":"),
                $(".p2align 7, 0", $body,)* ".p2align 14, 0"
            );
            #[allow(non_camel_case_types)]
            enum Which { $($name),*, LAST }
        };
    }
    // The first one makes an address with `adrp`: this page's
    // (A line each: for Apple's assembler a `;` starts a comment)
    functions! {
        beside ".long 0x90000008\n add x0, x8, x0\n ret"
        soon "cbz x0, 2f\n add x0, x0, #100\n ret\n 2: mov x0, #7\n ret"
        bit "tbnz w0, #0, 2f\n mov x0, #1\n ret\n 2: mov x0, #2\n ret"
        jumps_on "b 9f"
        led_to "9: add x0, x0, #3\n ret"
        big "stp x0, x1, [x8]\n stp x1, x0, [x8, #16]\n ret"
        calls "bl 2f\n 2: ret"
        short "ret"
        again "8: subs x0, x0, #1\n b.ne 8b\n ret"
        busy0 "stp x29, x30, [sp, #-16]!\n mov x29, sp\n mov x9, #3\n add x0, x0, x9\n ldp x29, x30, [sp], #16\n ret"
        busy1 "sub sp, sp, #32\n str x0, [sp, #8]\n ldr x9, [sp, #8]\n add x0, x9, #3\n add sp, sp, #32\n ret"
        busy2 "mov x9, x0\n mov x0, #3\n add x0, x9, x0\n ret"
        busy3 "add x0, x0, #1\n add x0, x0, #1\n add x0, x0, #1\n ret"
    }

    extern "C" {
        fn evi_hook_tests();
    }

    fn start(w: Which) -> usize {
        evi_hook_tests as *const () as usize + SLOT * w as usize
    }

    fn add(w: Which) -> Add {
        unsafe { std::mem::transmute(start(w)) }
    }

    fn image() -> Image {
        let first = start(Which::beside);
        let n = Which::LAST as usize;
        Image::of_functions(&(0..n).map(|i| first + SLOT * i).collect::<Vec<_>>(), first + SLOT * n)
    }

    #[test]
    fn the_original_works_from_elsewhere() {
        static KEPT: [OnceLock<Add>; 5] = [const { OnceLock::new() }; 5];
        extern "C" fn hook<const N: usize>(n: usize) -> usize {
            KEPT[N].get().unwrap()(n) * 10
        }
        let img = image();
        let page = start(Which::beside) & !0xfff;
        let all = || [add(Which::beside)(5), add(Which::soon)(5), add(Which::soon)(0), add(Which::bit)(5), add(Which::bit)(4), add(Which::jumps_on)(5), add(Which::led_to)(5)];
        assert_eq!(all(), [page + 5, 105, 7, 2, 1, 8, 8]);
        for (i, (f, hook)) in [(Which::beside, hook::<0> as Add), (Which::soon, hook::<1>), (Which::bit, hook::<2>), (Which::jumps_on, hook::<3>)].into_iter().enumerate() {
            let f = start(f);
            assert!(way(&img, f).unwrap().starts_with("by its code"));
            unsafe { install(&KEPT[i], &img, f, hook) }.unwrap();
            // The first instruction is all that changed, and it's a jump
            assert_eq!(unsafe { (f as *const u32).read_volatile() } >> 26, 0x05);
            static NEVER: OnceLock<Add> = OnceLock::new();
            assert!(unsafe { install(&NEVER, &img, f, hook) }.unwrap_err().contains("already"));
            assert!(NEVER.get().is_none());
        }
        assert_eq!(all(), [(page + 5) * 10, 1050, 70, 20, 10, 80, 8]);
        // One in front of where another leads
        unsafe { install(&KEPT[4], &img, start(Which::led_to), hook::<4>) }.unwrap();
        assert_eq!(all()[5..], [800, 80]);
    }

    #[test]
    fn what_would_go_wrong_stays_out() {
        static NEVER: OnceLock<Add> = OnceLock::new();
        extern "C" fn never(_: usize) -> usize {
            0
        }
        let img = image();
        for (f, why) in [(Which::calls, "a call"), (Which::short, "too short"), (Which::again, "jumps back")] {
            let f = start(f);
            let was = unsafe { (f as *const u32).read_volatile() };
            let e = unsafe { install(&NEVER, &img, f, never as Add) }.unwrap_err();
            assert!(e.contains(why), "{e}");
            assert_eq!(way(&img, f), Err(e));
            assert_eq!(unsafe { (f as *const u32).read_volatile() }, was);
        }
        assert!(unsafe { install(&NEVER, &img, start(Which::soon) + 4, never as Add) }.unwrap_err().contains("no function"));
        assert!(NEVER.get().is_none());
    }

    /// What's too big for a register is returned to where x8 says: that has to reach the original
    #[test]
    fn returns_what_the_original_wrote() {
        #[allow(improper_ctypes_definitions)]
        type Make = extern "C" fn(usize, usize) -> [usize; 4];
        static KEPT: OnceLock<Make> = OnceLock::new();
        #[allow(improper_ctypes_definitions)]
        extern "C" fn hook(a: usize, b: usize) -> [usize; 4] {
            let mut r = KEPT.get().unwrap()(a, b);
            r[3] += 1000;
            r
        }
        let make: Make = unsafe { std::mem::transmute(start(Which::big)) };
        assert_eq!(make(1, 2), [1, 2, 2, 1]);
        unsafe { install(&KEPT, &image(), start(Which::big), hook as Make) }.unwrap();
        assert_eq!(make(1, 2), [1, 2, 2, 1001]);
    }

    /// Goes in while others are inside all the time
    #[test]
    fn nobody_sees_half_a_hook() {
        const N: usize = 4;
        static KEPT: [OnceLock<Add>; N] = [const { OnceLock::new() }; N];
        static STOP: AtomicBool = AtomicBool::new(false);
        static BEFORE: AtomicUsize = AtomicUsize::new(0);
        static AFTER: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn hook<const I: usize>(n: usize) -> usize {
            KEPT[I].get().unwrap()(n) + 1000
        }
        let hooks: [(Which, Add); N] = [(Which::busy0, hook::<0>), (Which::busy1, hook::<1>), (Which::busy2, hook::<2>), (Which::busy3, hook::<3>)];
        let img = image();
        for (i, (f, hook)) in hooks.into_iter().enumerate() {
            let at = start(f);
            let f: Add = unsafe { std::mem::transmute(at) };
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
                    let (from, since) = (n.load(Ordering::Relaxed), Instant::now());
                    while n.load(Ordering::Relaxed) < from + 10_000 && since.elapsed() < Duration::from_secs(20) {
                        std::thread::yield_now();
                    }
                    n.load(Ordering::Relaxed) >= from + 10_000
                };
                let before = more(&BEFORE);
                let done = unsafe { install(&KEPT[i], &img, at, hook) };
                let after = done.is_ok() && more(&AFTER);
                STOP.store(true, Ordering::SeqCst);
                assert_eq!(done, Ok(()));
                assert!(before && after);
                assert_eq!(f(4), 1007);
            });
        }
    }
}

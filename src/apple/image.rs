//! Fixed layout of the Intel VisualizerService from iTunes 12.6.5. This
//! handles only this one, SHA-256 checked component. No app entry point,
//! Objective-C startup, plug-in discovery or DYLD initializers are run.
use super::platform;
use crate::assets::Service;
use anyhow::{Context, Result, bail, ensure};
use std::ffi::{CStr, c_void};
use std::io;
use std::ptr::NonNull;

const VM_BASE: usize = 0x1_0000_0000;
const DATA: usize = 0x137000;
const END: usize = 0x149000;
const CODE_END: usize = 0x63000;
const REBASE_LEN: usize = 2392;
const LAZY_BIND: usize = 1372424;
const LAZY_LEN: usize = 7928;

pub(super) struct Image {
    base: NonNull<u8>,
    cxx: NonNull<c_void>,
    cookie: Box<u64>,
}

impl Image {
    pub fn new(service: &Service) -> Result<Self> {
        ensure!(
            std::is_x86_feature_detected!("sse4.1"),
            "Magnetosphere needs SSE4.1"
        );
        // SAFETY: Service can only be constructed after checking the exact
        // image size and digest. All offsets are for that immutable version.
        unsafe {
            let cpp = libc::dlopen(c"libc++.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            let cxx = NonNull::new(cpp).context("install the LLVM libc++ runtime (libc++.so.1)")?;
            let mem = libc::mmap(
                std::ptr::null_mut(),
                END,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            if mem == libc::MAP_FAILED {
                libc::dlclose(cpp);
                return Err(io::Error::last_os_error())
                    .context("reserving space for Magnetosphere");
            }
            let mut image = Self {
                base: NonNull::new(mem.cast()).unwrap(),
                cxx,
                cookie: Box::default(),
            };
            ensure!(
                libc::getrandom((&mut *image.cookie as *mut u64).cast(), 8, 0) == 8,
                "cannot initialize the visualizer stack guard"
            );
            mem.cast::<u8>()
                .copy_from_nonoverlapping(service.bytes().as_ptr(), END);
            image.rebase(&service.bytes()[END..END + REBASE_LEN])?;
            image.bind(&service.bytes()[LAZY_BIND..LAZY_BIND + LAZY_LEN])?;
            // Code, constants and mutable state occupy separate ranges.
            if libc::mprotect(mem, CODE_END, libc::PROT_READ | libc::PROT_EXEC) != 0
                || libc::mprotect(mem.add(CODE_END), DATA - CODE_END, libc::PROT_READ) != 0
            {
                return Err(io::Error::last_os_error())
                    .context("setting visualizer memory protections");
            }
            Ok(image)
        }
    }

    pub fn function(&self, offset: usize) -> *const () {
        assert!((0x1720..0x61f10).contains(&offset));
        self.base.as_ptr().wrapping_add(offset).cast()
    }

    fn set(&mut self, slot: usize, value: usize) {
        assert!((DATA..END).contains(&slot) && slot.is_multiple_of(8));
        // SAFETY: a full aligned word inside the writable data section.
        unsafe { self.base.as_ptr().add(slot).cast::<usize>().write(value) }
    }

    // Apply the component's DATA pointer relocations, including C++ vtables.
    fn rebase(&mut self, mut table: &[u8]) -> Result<()> {
        ensure!(
            table.starts_with(&[0x11, 0x22]),
            "unexpected relocation header"
        );
        table = &table[2..];
        let mut slot = DATA + uleb(&mut table);
        let mut total = 0;
        while let Some((&opcode, rest)) = table.split_first() {
            table = rest;
            let (count, skip) = match opcode >> 4 {
                0 => break,
                3 => (0, uleb(&mut table)),
                4 => (0, (opcode & 15) as usize * 8),
                5 => ((opcode & 15) as usize, 0),
                6 => (uleb(&mut table), 0),
                7 => (1, uleb(&mut table)),
                8 => (uleb(&mut table), uleb(&mut table)),
                _ => bail!("unexpected VisualizerService relocation"),
            };
            if count == 0 {
                slot += skip;
            }
            for _ in 0..count {
                ensure!(
                    (DATA..END).contains(&slot) && slot.is_multiple_of(8),
                    "invalid relocation"
                );
                let address = unsafe { self.base.as_ptr().add(slot).cast::<usize>().read() };
                ensure!(
                    (VM_BASE..VM_BASE + END).contains(&address),
                    "invalid visualizer address"
                );
                self.set(slot, self.base.as_ptr() as usize + (address - VM_BASE));
                slot += 8 + skip;
                total += 1;
            }
        }
        ensure!(total == 6691, "incomplete visualizer relocation table");
        Ok(())
    }

    fn bind(&mut self, mut table: &[u8]) -> Result<()> {
        // Only the engine's libraries are needed. The service's macOS UI,
        // Metal, CoreText and XPC paths are never used.
        while table[0] == 0x72 {
            table = &table[1..];
            let slot = DATA + uleb(&mut table);
            let start = if table[0] == 0x20 { 4 } else { 3 };
            ensure!(table[start - 1] == b'_', "unexpected import name");
            let name = CStr::from_bytes_until_nul(&table[start..])?;
            table = &table[start + name.to_bytes_with_nul().len() + 2..];
            let symbol = name.to_str()?;
            let value = match symbol {
                _ if symbol.starts_with("gl") => {
                    let core = symbol.trim_end_matches("APPLE");
                    crate::display::gl_proc(core) as usize
                }
                _ if symbol.starts_with("_ZNSt3__1")
                    || matches!(symbol, "__cxa_guard_acquire" | "__cxa_guard_release") =>
                unsafe { libc::dlsym(self.cxx.as_ptr(), name.as_ptr()) as usize },
                "acosf" | "asinf" | "atan2f" | "atanf" | "calloc" | "cosf" | "exp" | "exp2f"
                | "fmod" | "free" | "hypot" | "log2" | "logf" | "malloc" | "memcmp" | "memcpy"
                | "memset" | "posix_memalign" | "powf" | "round" | "roundf" | "sin" | "sinf"
                | "strcmp" | "strlen" | "strncmp" | "tan" | "tanf" | "__stack_chk_fail"
                | "bzero" | "puts" | "printf" => unsafe {
                    libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) as usize
                },
                _ => platform::import(symbol),
            };
            ensure!(value != 0, "missing import {symbol}");
            self.set(slot, value);
        }
        // The four C++ allocation functions are non-lazy bindings.
        for (i, name) in [c"_ZdaPv", c"_ZdlPv", c"_Znam", c"_Znwm"]
            .iter()
            .enumerate()
        {
            let value = unsafe { libc::dlsym(self.cxx.as_ptr(), name.as_ptr()) };
            ensure!(!value.is_null(), "missing libc++ allocator");
            self.set(0x137ab8 + i * 8, value as usize);
        }
        self.set(0x1377e0, (&*self.cookie as *const u64) as usize);
        for (offset, pointer) in platform::globals() {
            self.set(offset, pointer);
        }
        Ok(())
    }
}

fn uleb(bytes: &mut &[u8]) -> usize {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&part, next) = bytes.split_first().unwrap();
        *bytes = next;
        value |= ((part & 127) as usize) << shift;
        if part < 128 {
            break;
        }
    }
    value
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: the owner destroys the visualizer before dropping the image.
        unsafe {
            libc::munmap(self.base.as_ptr().cast(), END);
            libc::dlclose(self.cxx.as_ptr());
        }
    }
}

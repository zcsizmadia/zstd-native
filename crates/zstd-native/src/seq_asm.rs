//! x86-64 assembly for the sequence loop: one `asm!` loop that decodes a
//! sequence (the three FSE states, their extra bits, the repeat offsets)
//! and executes it (literal copy, match copy), with all of its state in
//! registers (meta/zstd#4938, #5053 and #5054 move libzstd `dev` toward the
//! same: FSE states as table-entry pointers, the repeat offsets and the
//! sequence fields in scalars).
//!
//! It runs the common case only and returns to the Rust loop
//! (`block::sequences_body`) for everything else, which stays the fallback
//! and the `portable` path:
//!
//! - it stops before the last sequence of the block (which updates no
//!   state) and when fewer than 16 bytes of the bitstream remain before
//!   the reader's window (the sentinel reader's reloads are unchecked);
//! - a sequence whose literals or output (with `WILDCOPY_OVERLENGTH` of
//!   slack) don't fit, whose offset is under 16 with less than 8 bytes of
//!   the frame before the match, whose match starts in the dictionary and
//!   crosses its end (or comes within 32 bytes of it), or reaches past the
//!   dictionary, is decoded but not executed: the asm returns it as
//!   `pending` and the caller executes it with the Rust code (which also
//!   reports the corrupt ones).
//!
//! Registers in the loop:
//!
//! | register | holds |
//! |---|---|
//! | `r8` | bit container, left-aligned with a sentinel bit (`bits::FastBits`) |
//! | `r9` | bitstream window pointer |
//! | `r10`, `r11`, `r12` | literal length, match length, offset FSE state (cell pointers) |
//! | `r13`, `r14`, `r15` | repeat offsets 1-3 (`r13` is the sequence's offset) |
//! | `rbx` | output pointer |
//! | `rbp` | literal pointer |
//! | `rsi` | sequence table base (`SeqTables::cells`) |
//! | `rax`, `rcx`, `rdx`, `rdi`, `xmm0`, `xmm1` | temporaries |
//!
//! The loop's bounds (bitstream limit, literal end, output end, frame
//! start, dictionary end and length, shuffle tables) are loop-invariant
//! and read from the asm's stack frame; the sequence counter is there too
//! (one `dec` per sequence, off every dependency chain). No live value is
//! spilled.
//!
//! The copies: matches with offsets of 16 or more copy 32 bytes up front,
//! then 32 per step, as libzstd after 1.6.0 (meta/zstd#5155): a branch on
//! more than 16 bytes mispredicts often, one on more than 32 rarely.
//! Literals copy 16 up front (32 measured slower), then 32 per step.
//! Offsets under 16 use the byte-shuffle copies of `block::copy::shuffle`
//! (`init`, `back` and `adv` tables).
//!
//! Whether a match starts in the dictionary or in the output is close to
//! random in small frames, so it isn't a branch: `match - offset` is moved
//! by the distance from the frame's start to the dictionary's end with a
//! `cmov`.
//!
//! Uses BMI1/BMI2 (`tzcnt`, `shrx`, `shlx`, `bzhi`) and SSSE3 (`pshufb`):
//! call only when the CPU has them (`cpu::Features::bmi2` checks all).
#![allow(unsafe_code)]

use core::arch::asm;

use crate::fse::SeqSymbol;

/// The loop's state, in and out. Offsets are fixed by the template.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct SeqAsmArgs {
    /// `FastBits` container (0).
    pub bits: u64,
    /// `FastBits` window pointer (8).
    pub ip: *const u8,
    /// FSE states as cell pointers: literal length, match length, offset
    /// (16, 24, 32).
    pub ll: *const SeqSymbol,
    pub ml: *const SeqSymbol,
    pub of: *const SeqSymbol,
    /// Repeat offsets (40, 48, 56).
    pub rep: [usize; 3],
    /// Output pointer (64).
    pub op: *mut u8,
    /// Literal pointer (72).
    pub lp: *const u8,
    /// Sequences left in the block, including the last (80).
    pub n: usize,
    /// In: the combined sequence table (88).
    pub tp: *const SeqSymbol,
    /// In: the lowest window pointer of the bitstream reader, its start
    /// plus 16 (96).
    pub limit: *const u8,
    /// In: end of the literals (104).
    pub lit_end: *const u8,
    /// In: end of the output minus `WILDCOPY_OVERLENGTH` (112).
    pub oend_w: *const u8,
    /// In: start of the frame's output (120).
    pub prefix_start: *const u8,
    /// In: end and length of the dictionary (128, 136).
    pub dict_end: *const u8,
    pub dict_len: usize,
    /// In: `block::copy::shuffle`'s tables (144): `init` at 0, `adv` at
    /// 256, `back` at 512, 16 bytes per offset.
    pub shuf: *const u8,
    /// Out: the literal and match length of a decoded but not executed
    /// sequence (152, 160), whose offset is `rep[0]`, when `pending` (168)
    /// is 1.
    pub pend_lit: usize,
    pub pend_match: usize,
    pub pending: usize,
}

/// The three FSE state updates (literal length, match length, offset bits
/// in that order in the stream): each state's bits straight from the
/// container, in parallel, then one shift for all of them. The next state
/// is `next_state + bits` in 16 bits (`add di, word ptr`: the bits are
/// under 2^9 and the sum is a table index, no carry out). Clobbers `rax`,
/// `rdi`, `r15`.
macro_rules! state_update {
    () => {
        concat!(
            "xor edi, edi\n",
            "movzx r15d, byte ptr [r10 + 3]\n",
            "sub edi, r15d\n",
            "shrx rax, r8, rdi\n",
            "bzhi rax, rax, r15\n",
            "add ax, word ptr [r10]\n",
            "lea r10, [rsi + rax*8]\n",
            "movzx r15d, byte ptr [r11 + 3]\n",
            "sub edi, r15d\n",
            "shrx rax, r8, rdi\n",
            "bzhi rax, rax, r15\n",
            "add ax, word ptr [r11]\n",
            "lea r11, [rsi + rax*8]\n",
            "movzx r15d, byte ptr [r12 + 3]\n",
            "sub edi, r15d\n",
            "shrx rax, r8, rdi\n",
            "bzhi rax, rax, r15\n",
            "add ax, word ptr [r12]\n",
            "lea r12, [rsi + rax*8]\n",
            "neg edi\n",
            "shlx r8, r8, rdi\n",
        )
    };
}

/// `FastBits::reload`. Clobbers `rax`, `rdi`.
macro_rules! reload {
    () => {
        concat!(
            "tzcnt rax, r8\n",
            "mov edi, eax\n",
            "shr eax, 3\n",
            "and edi, 7\n",
            "sub r9, rax\n",
            "mov r8, qword ptr [r9]\n",
            "or r8, 1\n",
            "shlx r8, r8, rdi\n",
        )
    };
}

/// 32 bytes from `[$s]` to `[$d]`, in two 16-byte steps (the second load
/// after the first store: overlapping matches with offsets of 16 to 31).
macro_rules! copy32 {
    ($d:literal, $s:literal) => {
        concat!(
            "movdqu xmm0, xmmword ptr [",
            $s,
            "]\n",
            "movdqu xmmword ptr [",
            $d,
            "], xmm0\n",
            "movdqu xmm1, xmmword ptr [",
            $s,
            " + 16]\n",
            "movdqu xmmword ptr [",
            $d,
            " + 16], xmm1\n",
        )
    };
}

/// The loop. Stack frame: the argument pointer (0), the sequence counter
/// (8), the bitstream limit (16), literal end (24), output end (32), frame
/// start (40), the distance from the frame start to the dictionary's end
/// (48), the dictionary's length (56), shuffle tables (64)
/// and repeat offset 3 (72).
macro_rules! seq_loop {
    () => {
        concat!(
            "push rbx\n",
            "push rbp\n",
            "sub rsp, 80\n",
            "mov qword ptr [rsp], rax\n",
            "mov r8, qword ptr [rax]\n",
            "mov r9, qword ptr [rax + 8]\n",
            "mov r10, qword ptr [rax + 16]\n",
            "mov r11, qword ptr [rax + 24]\n",
            "mov r12, qword ptr [rax + 32]\n",
            "mov r13, qword ptr [rax + 40]\n",
            "mov r14, qword ptr [rax + 48]\n",
            "mov rcx, qword ptr [rax + 56]\n",
            "mov qword ptr [rsp + 72], rcx\n",
            "mov rbx, qword ptr [rax + 64]\n",
            "mov rbp, qword ptr [rax + 72]\n",
            "mov rsi, qword ptr [rax + 88]\n",
            "mov rcx, qword ptr [rax + 80]\n",
            "mov qword ptr [rsp + 8], rcx\n",
            "mov rcx, qword ptr [rax + 96]\n",
            "mov qword ptr [rsp + 16], rcx\n",
            "mov rcx, qword ptr [rax + 104]\n",
            "mov qword ptr [rsp + 24], rcx\n",
            "mov rcx, qword ptr [rax + 112]\n",
            "mov qword ptr [rsp + 32], rcx\n",
            "mov rcx, qword ptr [rax + 120]\n",
            "mov qword ptr [rsp + 40], rcx\n",
            "mov rcx, qword ptr [rax + 128]\n",
            "sub rcx, qword ptr [rax + 120]\n",
            "mov qword ptr [rsp + 48], rcx\n",
            "mov rcx, qword ptr [rax + 136]\n",
            "mov qword ptr [rsp + 56], rcx\n",
            "mov rcx, qword ptr [rax + 144]\n",
            "mov qword ptr [rsp + 64], rcx\n",
            ".p2align 6\n",
            // Loop top: the extra bit counts (eax offset, ecx match length,
            // edx all three), and the offset. Codes 0 and 1 (repeat
            // offsets) out of line.
            "20:\n",
            "movzx eax, byte ptr [r12 + 2]\n",
            "movzx ecx, byte ptr [r11 + 2]\n",
            "movzx edx, byte ptr [r10 + 2]\n",
            "add edx, eax\n",
            "add edx, ecx\n",
            "cmp eax, 1\n",
            "jbe 22f\n",
            "mov edi, eax\n",
            "neg edi\n",
            "shrx rdi, r8, rdi\n",
            "add edi, dword ptr [r12 + 4]\n",
            "mov qword ptr [rsp + 72], r14\n",
            "mov r14, r13\n",
            "mov r13, rdi\n",
            // The match and literal lengths, read from the container at
            // their positions (`bzhi`: 0 extra bits read as 0), and one
            // shift for all the extra bits. 31 or more take a reload
            // between the match and literal lengths (`block::decode_sequence`).
            "21:\n",
            "shlx r15, r8, rax\n",
            "add eax, ecx\n",
            "mov edi, ecx\n",
            "neg edi\n",
            "shrx rdi, r15, rdi\n",
            "bzhi rdi, rdi, rcx\n",
            "cmp edx, 31\n",
            "jae 25f\n",
            "shlx r8, r8, rdx\n",
            "shlx r15, r15, rcx\n",
            "add edi, dword ptr [r11 + 4]\n",
            "mov edx, edi\n",
            "movzx eax, byte ptr [r10 + 2]\n",
            "24:\n",
            "mov edi, eax\n",
            "neg edi\n",
            "shrx rdi, r15, rdi\n",
            "bzhi rdi, rdi, rax\n",
            "add edi, dword ptr [r10 + 4]\n",
            "mov ecx, edi\n",
            // The next states and the reload before the execution, so the
            // next sequence's decode doesn't wait behind the copies.
            state_update!(),
            reload!(),
            "dec qword ptr [rsp + 8]\n",
            // Gates: rcx = literal length, rdx = match length, r13 = offset.
            "lea rax, [rbp + rcx]\n",
            "cmp rax, qword ptr [rsp + 24]\n",
            "ja 36f\n",
            "lea rdi, [rbx + rcx]\n",
            "lea rax, [rdi + rdx]\n",
            "cmp rax, qword ptr [rsp + 32]\n",
            "ja 36f\n",
            "mov rax, rdi\n",
            // rax = output before the match in the frame. The offset is at
            // most that plus the dictionary (so a corrupt one, all ones,
            // stops here).
            "sub rax, qword ptr [rsp + 40]\n",
            "mov r15, qword ptr [rsp + 56]\n",
            "add r15, rax\n",
            "cmp r13, r15\n",
            "ja 36f\n",
            // r15 = where the match starts before the dictionary's end,
            // minus 1: negative if it starts in the output. Unsigned, that
            // is far over `match length + 31`; a match in the dictionary
            // within 32 bytes of its end is under it.
            "mov r15, r13\n",
            "sub r15, rax\n",
            "dec r15\n",
            "lea rax, [rdx + 31]\n",
            "cmp r15, rax\n",
            "jb 36f\n",
            // The match source: `match - offset`, plus the distance from the
            // frame's start to the dictionary's end if it starts there.
            "xor eax, eax\n",
            "test r15, r15\n",
            "cmovns rax, qword ptr [rsp + 48]\n",
            "add rax, rdi\n",
            "sub rax, r13\n",
            // Literals: rax = match source, rdi = match destination.
            "40:\n",
            "movdqu xmm0, xmmword ptr [rbp]\n",
            "movdqu xmmword ptr [rbx], xmm0\n",
            "cmp rcx, 16\n",
            "ja 26f\n",
            "add rbp, rcx\n",
            "27:\n",
            "cmp r13, 16\n",
            "jb 31f\n",
            // Match, offset 16 or more.
            "28:\n",
            copy32!("rdi", "rax"),
            "cmp rdx, 32\n",
            "ja 29f\n",
            "30:\n",
            "lea rbx, [rdi + rdx]\n",
            "cmp qword ptr [rsp + 8], 1\n",
            "jbe 38f\n",
            "cmp r9, qword ptr [rsp + 16]\n",
            "jae 20b\n",
            "jmp 38f\n",
            // Offset codes 0 and 1: repeat offsets (eax = 0 or 1 extra bit;
            // keeps eax, ecx, edx).
            "22:\n",
            "test eax, eax\n",
            "jnz 23f\n",
            "cmp dword ptr [r10 + 4], 0\n",
            "jne 21b\n",
            "mov rdi, r13\n",
            "mov r13, r14\n",
            "mov r14, rdi\n",
            "jmp 21b\n",
            "23:\n",
            "mov rdi, r8\n",
            "shr rdi, 63\n",
            "xor r15d, r15d\n",
            "cmp dword ptr [r10 + 4], 0\n",
            "sete r15b\n",
            "add rdi, r15\n",
            "mov r15, r14\n",
            "cmp rdi, 1\n",
            "cmove r15, qword ptr [rsp + 72]\n",
            "cmp rdi, 2\n",
            "jne 42f\n",
            "lea r15, [r13 - 1]\n",
            "42:\n",
            "cmp r15, 1\n",
            "sbb r15, 0\n",
            "test rdi, rdi\n",
            "jz 43f\n",
            "mov qword ptr [rsp + 72], r14\n",
            "43:\n",
            "mov r14, r13\n",
            "mov r13, r15\n",
            "jmp 21b\n",
            // 31 or more extra bits: consume the offset and match length
            // bits, reload, then read the literal length from the new
            // container (rdi = match length bits, eax = their position).
            "25:\n",
            "shlx r8, r8, rax\n",
            "add edi, dword ptr [r11 + 4]\n",
            "mov edx, edi\n",
            reload!(),
            "movzx eax, byte ptr [r10 + 2]\n",
            "mov r15, r8\n",
            "shlx r8, r8, rax\n",
            "jmp 24b\n",
            // Literals over 16 bytes: rbx and rbp step to the end.
            "26:\n",
            "add rbp, 16\n",
            "add rbx, 16\n",
            "39:\n",
            copy32!("rbx", "rbp"),
            "add rbp, 32\n",
            "add rbx, 32\n",
            "cmp rbx, rdi\n",
            "jb 39b\n",
            "sub rbp, rbx\n",
            "add rbp, rdi\n",
            "jmp 27b\n",
            // Matches over 16 bytes: rdi + rdx stays the match end.
            "29:\n",
            "add rax, 32\n",
            "add rdi, 32\n",
            "sub rdx, 32\n",
            "41:\n",
            copy32!("rdi", "rax"),
            "add rax, 32\n",
            "add rdi, 32\n",
            "sub rdx, 32\n",
            "ja 41b\n",
            "jmp 30b\n",
            // Offsets under 16 (never in the dictionary: those are within 32
            // bytes of its end), with 8 or more output bytes before the
            // match: the shuffle copies. rbx is free until 30.
            "31:\n",
            "mov rbx, rdi\n",
            "sub rbx, qword ptr [rsp + 40]\n",
            "cmp rbx, 8\n",
            "jb 35f\n",
            "mov rcx, qword ptr [rsp + 64]\n",
            "mov rbx, r13\n",
            "shl rbx, 4\n",
            "cmp r13, 8\n",
            "jb 32f\n",
            // Offsets 8 to 15 up to 16 bytes: two 8-byte copies, the second
            // from bytes the first may have just written (as the Rust loop:
            // offset 8 forwards whole stores in integer columns).
            "cmp rdx, 16\n",
            "ja 37f\n",
            "mov rcx, qword ptr [rax]\n",
            "mov qword ptr [rdi], rcx\n",
            "mov rcx, qword ptr [rax + 8]\n",
            "mov qword ptr [rdi + 8], rcx\n",
            "jmp 30b\n",
            "37:\n",
            "movq xmm0, qword ptr [rax]\n",
            "movq xmm1, qword ptr [rdi - 8]\n",
            "punpcklqdq xmm0, xmm1\n",
            "pshufb xmm0, xmmword ptr [rcx + rbx]\n",
            "jmp 33f\n",
            "32:\n",
            "movq xmm0, qword ptr [rdi - 8]\n",
            "pshufb xmm0, xmmword ptr [rcx + rbx + 512]\n",
            "33:\n",
            "movdqu xmmword ptr [rdi], xmm0\n",
            "cmp rdx, 16\n",
            "jbe 30b\n",
            "movdqa xmm1, xmmword ptr [rcx + rbx + 256]\n",
            "lea rax, [rdi + 16]\n",
            "lea rbx, [rdi + rdx]\n",
            "34:\n",
            "pshufb xmm0, xmm1\n",
            "movdqu xmmword ptr [rax], xmm0\n",
            "add rax, 16\n",
            "cmp rax, rbx\n",
            "jb 34b\n",
            "jmp 30b\n",
            // Pending: decoded (states updated, counted), not executed.
            // Too close to the frame's start for the shuffle copies: back to
            // before the literals (rcx is still their length).
            "35:\n",
            "mov rbx, rdi\n",
            "sub rbx, rcx\n",
            "sub rbp, rcx\n",
            "36:\n",
            "mov rax, qword ptr [rsp]\n",
            "mov qword ptr [rax + 152], rcx\n",
            "mov qword ptr [rax + 160], rdx\n",
            "mov qword ptr [rax + 168], 1\n",
            "38:\n",
            "mov rax, qword ptr [rsp]\n",
            "mov qword ptr [rax], r8\n",
            "mov qword ptr [rax + 8], r9\n",
            "mov qword ptr [rax + 16], r10\n",
            "mov qword ptr [rax + 24], r11\n",
            "mov qword ptr [rax + 32], r12\n",
            "mov qword ptr [rax + 40], r13\n",
            "mov qword ptr [rax + 48], r14\n",
            "mov rcx, qword ptr [rsp + 72]\n",
            "mov qword ptr [rax + 56], rcx\n",
            "mov qword ptr [rax + 64], rbx\n",
            "mov qword ptr [rax + 72], rbp\n",
            "mov rcx, qword ptr [rsp + 8]\n",
            "mov qword ptr [rax + 80], rcx\n",
            "add rsp, 80\n",
            "pop rbp\n",
            "pop rbx\n",
        )
    };
}

/// Decodes and executes sequences until the block's last one, the end of
/// the fast bitstream region, or a sequence the asm doesn't execute
/// (returned in `pend_lit`, `pend_match`, `pending`; see the module).
///
/// # Safety
///
/// The CPU has BMI1, BMI2 and SSSE3. On entry `n > 1`, `ip >= limit`,
/// `limit - 16` is the start of the bitstream and `ip + 8` is inside it,
/// `bits` is the `FastBits` container at `ip`; `ll`, `ml`, `of` point at
/// cells of the table at `tp` (`SEQ_TABLE_SIZE` cells, built by
/// `fse::build_seq_table*`, whose next states stay inside the table);
/// `lp <= lit_end` with `WILDCOPY_OVERLENGTH` readable bytes after
/// `lit_end`; `op <= oend_w + WILDCOPY_OVERLENGTH`, all writable, the
/// output from `prefix_start` to `op` written; `dict_end - dict_len ..
/// dict_end` readable and not inside the writable output; `shuf` points
/// at the shuffle tables (16-byte aligned); `pending == 0`.
pub(crate) unsafe fn run(args: &mut SeqAsmArgs) {
    debug_assert!(args.n > 1 && args.ip >= args.limit && args.pending == 0);
    debug_assert!(args.lp <= args.lit_end);
    debug_assert!((args.shuf as usize).is_multiple_of(16));
    // SAFETY: per the caller. Every write is bounded by the gates (the
    // sequence plus 32 bytes of copy slack ends at or before
    // `oend_w + 32`, the shuffle copies write at most 15 bytes past the
    // match), every read is in the literals (plus their 32 bytes of slack),
    // in the output between `prefix_start` and the match, or in the
    // dictionary at least 32 bytes before its end; the bitstream reloads
    // move `ip` back at most 16 bytes per sequence and the loop stops below
    // `limit`. Registers the template touches are declared clobbered or
    // saved by the template itself (`rbx`, `rbp`, on the stack).
    unsafe {
        asm!(
            seq_loop!(),
            inout("rax") args as *mut SeqAsmArgs => _,
            out("rcx") _, out("rdx") _, out("rsi") _, out("rdi") _,
            out("r8") _, out("r9") _, out("r10") _, out("r11") _,
            out("r12") _, out("r13") _, out("r14") _, out("r15") _,
            out("xmm0") _, out("xmm1") _,
        );
    }
}

// Physical address of a symbol, before the MMU is on.
.macro PA reg, sym
    ldr     \reg, =\sym
    ldr     x16, ={PHYS_OFFSET}
    sub     \reg, \reg, x16
.endm

.macro DROP_TO_EL1 target
    mov     x0, #(1 << 31)
    msr     hcr_el2, x0
    mov     x0, #3
    msr     cnthctl_el2, x0
    msr     cntvoff_el2, xzr
    ldr     x0, ={SCTLR_BASE}
    msr     sctlr_el1, x0
    mov     x0, #0x3c5
    msr     spsr_el2, x0
    adr     x0, \target
    msr     elr_el2, x0
    eret
.endm

.section .rodata
.balign 8
.global secondary_entry_pa
secondary_entry_pa:
    .quad   secondary_entry

// ---------------------------------------------------------------- header
.section .text.boot
.global _start
_start:
    b       _real_start
    .long   0
    .quad   0
    .quad   __image_size
    .quad   0xa
    .quad   0, 0, 0
    .ascii  "ARM\x64"
    .long   0

// ------------------------------------------- idmap: runs at its physical address
.section .idmap.text, "ax"

_real_start:
    msr     tpidr_el1, xzr
    mov     x19, x0                     // DTB (physical)
    mrs     x20, CurrentEL
    lsr     x20, x20, #2

    mrs     x0, mpidr_el1
    and     x0, x0, #0xff
    cbnz    x0, .Lpark_low

    cmp     x20, #2
    b.ne    .Lel1

    PA      x0, __stack_top
    mov     sp, x0
    PA      x0, el2_vectors
    msr     vbar_el2, x0
    isb
    DROP_TO_EL1 .Lel1

.Lel1:
    // Early table: every GiB is Device, the GiB holding the image is RAM.
    adrp    x0, early_l1
    add     x0, x0, :lo12:early_l1
    ldr     x1, ={DEVICE}
    mov     x2, #512
    mov     x3, x0
    mov     x7, #0x40000000
1:  str     x1, [x3], #8
    add     x1, x1, x7
    subs    x2, x2, #1
    b.ne    1b

    adr     x4, _start
    lsr     x4, x4, #30
    ldr     x5, ={EARLY_RAM}
    orr     x5, x5, x4, lsl #30
    str     x5, [x0, x4, lsl #3]

    // The walker must not see stale cache lines for the table.
    dsb     sy
    mrs     x2, ctr_el0
    ubfx    x2, x2, #16, #4
    mov     x3, #4
    lsl     x2, x3, x2                  // D-cache line size in bytes
    mov     x3, x0
    add     x6, x0, #4096
2:  dc      ivac, x3
    add     x3, x3, x2
    cmp     x3, x6
    b.lo    2b
    dsb     sy

    bl      early_enable_mmu
    ldr     x0, =_high_entry
    br      x0

.Lpark_low:
    wfe
    b       .Lpark_low

// Enable the MMU with early_l1 in both TTBR0 and TTBR1. Clobbers x0-x2.
early_enable_mmu:
    ldr     x0, ={MAIR}
    msr     mair_el1, x0

    ldr     x0, ={TCR_BASE}
    mrs     x1, id_aa64mmfr0_el1
    and     x1, x1, #0xf
    mov     x2, #5
    cmp     x1, x2
    csel    x1, x1, x2, lo              // min(PARange, 5)
    orr     x0, x0, x1, lsl #32
    msr     tcr_el1, x0

    adrp    x1, early_l1
    add     x1, x1, :lo12:early_l1
    msr     ttbr0_el1, x1
    msr     ttbr1_el1, x1
    isb
    tlbi    vmalle1
    dsb     nsh
    isb

    ldr     x0, ={SCTLR_BASE}
    orr     x0, x0, #(1 << 0)           // M
    msr     sctlr_el1, x0
    isb
    orr     x0, x0, #(1 << 2)           // C
    msr     sctlr_el1, x0
    isb
    ic      iallu
    dsb     nsh
    isb
    orr     x0, x0, #(1 << 12)          // I
    msr     sctlr_el1, x0
    isb
    ret

// void idmap_set_ttbr1(u64 root): replace TTBR1 while running through TTBR0.
.global idmap_set_ttbr1
idmap_set_ttbr1:
    msr     ttbr1_el1, x0
    isb
    tlbi    vmalle1
    dsb     nsh
    isb
    ret

.global secondary_entry
secondary_entry:
    msr     tpidr_el1, xzr
    msr     daifset, #0xf
    mov     x19, x0                     // stack top, virtual: only used after the jump
    mrs     x20, CurrentEL
    lsr     x20, x20, #2

    cmp     x20, #2
    b.ne    .Lsec_el1

    ldr     x16, ={PHYS_OFFSET}
    sub     x0, x19, x16
    mov     sp, x0
    PA      x0, el2_vectors
    msr     vbar_el2, x0
    isb
    DROP_TO_EL1 .Lsec_el1

.Lsec_el1:
    bl      early_enable_mmu
    ldr     x0, =_secondary_high
    br      x0

.section .idmap.data, "aw", @progbits
.balign 4096
early_l1:
    .skip   4096

// ------------------------------------------------ everything below runs high
.section .text

_high_entry:
    adrp    x0, __stack_top
    add     x0, x0, :lo12:__stack_top
    mov     sp, x0
    adrp    x0, el1_vectors
    add     x0, x0, :lo12:el1_vectors
    msr     vbar_el1, x0
    isb

    ldr     x0, =__bss_start
    ldr     x1, =__bss_end
1:  cmp     x0, x1
    b.hs    2f
    str     xzr, [x0], #8
    b       1b
2:
    mov     x0, x19
    mov     x1, x20
    bl      kmain
3:  wfe
    b       3b

_secondary_high:
    mov     sp, x19
    adrp    x0, el1_vectors
    add     x0, x0, :lo12:el1_vectors
    msr     vbar_el1, x0
    isb
    bl      secondary_kmain
4:  wfe
    b       4b

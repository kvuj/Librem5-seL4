/* SPDX-License-Identifier: GPL-2.0-only
 *
 * Saves what the processor loses in suspend, asks the firmware for it, and puts everything back. See suspend.c.
 */
#include <config.h>
#include <machine/assembler.h>

/* First the interrupt controller's switch to registers: the others of it do not work before. */
#define SWITCHES icc_sre_el2, icc_sre_el1

/* All that seL4 writes; kernel/build.py compares this with the finished kernel. Some more are from the loader
 * or the firmware: vpidr_el2, hstr_el2. TCR_EL2, MAIR_EL2 (both from the loader), TTBR0_EL2 and SCTLR_EL2 are apart. */
#define REGISTERS \
    hcr_el2, vtcr_el2, vttbr_el2, vbar_el2, tpidr_el2, cptr_el2, mdcr_el2, hstr_el2, vpidr_el2, vmpidr_el2, elr_el2, spsr_el2, \
    cnthctl_el2, cntvoff_el2, cnthp_cval_el2, cnthp_ctl_el2, cntkctl_el1, cntv_cval_el0, cntv_ctl_el0, \
    icc_pmr_el1, icc_bpr1_el1, icc_ctlr_el1, icc_igrpen1_el1, ich_hcr_el2, ich_vmcr_el2, ich_ap1r0_el2, \
    sctlr_el1, tcr_el1, mair_el1, amair_el1, ttbr0_el1, ttbr1_el1, vbar_el1, tpidr_el1, contextidr_el1, cpacr_el1, csselr_el1, \
    sp_el1, elr_el1, spsr_el1, esr_el1, far_el1, afsr0_el1, afsr1_el1, par_el1, pmuserenr_el0, \
    sp_el0, tpidr_el0, tpidrro_el0, \
    osdlr_el1, mdscr_el1, dbgbvr0_el1, dbgbvr1_el1, dbgbvr2_el1, dbgbvr3_el1, dbgbvr4_el1, dbgbvr5_el1, \
    dbgbcr0_el1, dbgbcr1_el1, dbgbcr2_el1, dbgbcr3_el1, dbgbcr4_el1, dbgbcr5_el1, \
    dbgwvr0_el1, dbgwvr1_el1, dbgwvr2_el1, dbgwvr3_el1, dbgwcr0_el1, dbgwcr1_el1, dbgwcr2_el1, dbgwcr3_el1

#define SYSTEM_SUSPEND 0xc400000e
#define FPU_REFUSED (1 << 10)

.set saved, 0
.macro save registers:vararg
    .irp register, \registers
    .set saved, saved + 1
    mrs     x4, \register
    str     x4, [x3], #8
    .endr
.endm
.macro restore registers:vararg
    .irp register, \registers
    ldr     x4, [x3], #8
    msr     \register, x4
    .endr
.endm
.macro fpu_on
    mrs     x4, cptr_el2
    bic     x4, x4, #FPU_REFUSED
    msr     cptr_el2, x4
    isb
.endm
.macro fpu what
    .irp n, 0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30
    fpu_pair \what, \n, %(\n + 1)
    .endr
.endm
.altmacro
.macro fpu_pair what, a, b
    \what   q\a, q\b, [x3], #32
.endm

.section .text

/* word_t suspendProcessor(struct suspend *place, paddr_t place, paddr_t suspendAwake)
 * 0 after a suspend, or the firmware's error if it refuses. */
BEGIN_FUNC(suspendProcessor)
    mrs     x3, tcr_el2
    mrs     x4, mair_el2
    stp     x3, x4, [x0, #16]
    mrs     x3, ttbr0_el2
    mrs     x4, sctlr_el2
    stp     x3, x4, [x0, #32]
    ldr     x3, =mapped
    stp     x0, x3, [x0, #48]
    mov     x3, sp
    stp     x3, x19, [x0, #64]
    stp     x20, x21, [x0, #80]
    stp     x22, x23, [x0, #96]
    stp     x24, x25, [x0, #112]
    stp     x26, x27, [x0, #128]
    stp     x28, x29, [x0, #144]
    str     x30, [x0, #160]
    add     x3, x0, #176
    save    SWITCHES
    save    REGISTERS
    fpu_on
    save    fpcr, fpsr
    fpu     stp
    .if saved > 96 + 2
    .error "make `registers` in suspend.c larger"
    .endif
    mov     x19, x0             /* the firmware keeps x19 */
1:  dc      civac, x0           /* it is read without caches later */
    add     x0, x0, #64
    cmp     x0, x3
    b.lo    1b
    dsb     sy

    mov     x3, x1
    mov     x1, x2
    mov     x2, x3
    ldr     x0, =SYSTEM_SUSPEND
    smc     #0
    mov     x1, x0              /* refused. Restoring does no harm */
    mov     x0, x19
    b       back
END_FUNC(suspendProcessor)

/* From here after a suspend: at the physical address, without MMU. x0 is the physical address of the place. */
BEGIN_FUNC(suspendAwake)
    msr     daifset, #15
    msr     spsel, #1
    ldp     x1, x2, [x0]        /* our table */
    ldp     x3, x4, [x0, #16]
    msr     ttbr0_el2, x1
    msr     tcr_el2, x3
    msr     mair_el2, x4
    isb
    tlbi    alle2
    ic      iallu
    dsb     sy
    isb
    ldp     x3, x4, [x0, #32]
    ldp     x0, x5, [x0, #48]
    msr     sctlr_el2, x4       /* MMU and caches on. This address is still valid, by our table */
    isb
    br      x5
mapped:
    msr     ttbr0_el2, x3       /* seL4's own table */
    isb
    tlbi    alle2
    dsb     sy
    isb
    mov     x1, #0
back:
    add     x3, x0, #176
    restore SWITCHES
    isb
    msr     oslar_el1, xzr      /* debugging is locked after a start */
    isb
    restore REGISTERS
    mrs     x2, cptr_el2
    fpu_on
    restore fpcr, fpsr
    fpu     ldp
    msr     cptr_el2, x2
    tlbi    alle1
    dsb     sy
    isb
    ldp     x3, x19, [x0, #64]
    mov     sp, x3
    ldp     x20, x21, [x0, #80]
    ldp     x22, x23, [x0, #96]
    ldp     x24, x25, [x0, #112]
    ldp     x26, x27, [x0, #128]
    ldp     x28, x29, [x0, #144]
    ldr     x30, [x0, #160]
    mov     x0, x1
    ret
END_FUNC(suspendAwake)

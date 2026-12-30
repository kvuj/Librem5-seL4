/* SPDX-License-Identifier: GPL-2.0-only
 *
 * Real suspend for the Librem 5: PSCI's SYSTEM_SUSPEND switches the processor off, and the memory and the devices
 * stay. A program with the right to call the firmware asks for it as for any other call. The address
 * where it goes on is ours, and it gets 0 as the answer when the phone is awake again.
 *
 * Not saved: virtual machines (ICH_LR*), which this system does not have.
 */
#include <config.h>

#ifdef CONFIG_ALLOW_SMC_CALLS
#if !defined(CONFIG_ARM_HYPERVISOR_SUPPORT) || !defined(CONFIG_ARCH_AARCH64) || CONFIG_MAX_NUM_NODES != 1
#error "suspend.S is for one processor, with the kernel in EL2"
#endif

#include <machine.h>
#include <model/statedata.h>
#include <arch/kernel/vspace.h>

#define NOT_SUPPORTED ((word_t) -1)
#define SYSTEM_RESET  0x84000009

compile_assert(suspend_low_addresses_are_free, GET_KPT_INDEX(PPTR_BASE, KLVL_FRM_ARM_PT_LVL(0)) != 0)

/* suspend.S knows the first fields. */
static struct suspend {
    paddr_t table;
    word_t unused;
    word_t kernel[20];   /* from TCR_EL2 to x30 */
    word_t registers[96 + 2 + 64];  /* suspend.S checks that they fit, and the FPU */
} suspend_place ALIGN(64);

/* For the moment when the MMU goes on: seL4's memory, and the 1 GB around suspendAwake also at its physical address.
 * (seL4's own window to physical memory is not executable.) */
static pte_t suspend_table[BIT(PT_INDEX_BITS)] ALIGN_BSS(BIT(seL4_PageTableBits));
static pte_t suspend_gigabytes[BIT(PT_INDEX_BITS)] ALIGN_BSS(BIT(seL4_PageTableBits));

word_t suspendProcessor(struct suspend *place, paddr_t physical, paddr_t awake);
void suspendAwake(void);
word_t suspendSystem(void);

word_t suspendSystem(void)
{
    if (!config_set(CONFIG_ARM_GIC_V3_SUPPORT)) {
        return NOT_SUPPORTED;
    }
    paddr_t awake = addrFromKPPtr(suspendAwake);
    word_t window = GET_KPT_INDEX(PPTR_BASE, KLVL_FRM_ARM_PT_LVL(0));
    suspend_table[window] = armKSGlobalKernelPGD[window];
    suspend_table[0] = pte_pte_table_new(addrFromKPPtr(suspend_gigabytes));
    /* As map_kernel_elf_image: executable, cached, only for the kernel. */
    suspend_gigabytes[awake >> seL4_HugePageBits] =
        pte_pte_page_new(0, awake & ~MASK(seL4_HugePageBits), 0, 1, 0, 0, NORMAL);
    suspend_place.table = addrFromKPPtr(suspend_table);
    cleanCacheRange_RAM((word_t) suspend_table, (word_t) suspend_table + sizeof(suspend_table) - 1, addrFromKPPtr(suspend_table));
    cleanCacheRange_RAM((word_t) suspend_gigabytes, (word_t) suspend_gigabytes + sizeof(suspend_gigabytes) - 1,
                        addrFromKPPtr(suspend_gigabytes));

    ticks_t before = getCurrentTime();
    word_t answer = suspendProcessor(&suspend_place, addrFromKPPtr(&suspend_place), awake);
    if (getCurrentTime() < before) {
        /* Every program would wait until the old time comes again. */
        register word_t call asm("x0") = SYSTEM_RESET;
        asm volatile("smc #0" : "+r"(call) :: "memory");
    }
    /* The time in suspend is nobody's work. */
    NODE_STATE(ksCurTime) = getCurrentTime();
    return answer;
}

#endif

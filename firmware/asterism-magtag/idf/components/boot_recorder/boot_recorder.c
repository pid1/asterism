/*
 * Notes each early startup step in the startup record (boot_record.h), and
 * the reason if one panics. On the ESP32-S2 nothing the application prints
 * before its USB console starts is visible, a panic included.
 *
 * ESP-IDF has no hooks here, so the linker routes its own calls through the
 * __wrap_ functions below (`--wrap`, in ../../../build.rs). Each does what
 * the original does; two do more: the one for the brownout detector frees a
 * stuck detector first, and the one for the USB console leaves the bus first.
 */
#include <stdbool.h>
#include <stdint.h>
#include "boot_record.h"
#include "esp_attr.h"
#include "esp_err.h"
#include "esp_private/panic_internal.h"
#include "esp_rom_regi2c.h"
#include "esp_rom_sys.h"
#include "soc/regi2c_brownout.h"
#include "soc/reset_reasons.h"
#include "soc/rtc_cntl_reg.h"
#include "soc/soc.h"
#include "soc/usb_reg.h"
#include "soc/usb_struct.h"
#include "xtensa_context.h"

extern char *g_panic_abort_details;
extern bool g_panic_abort;

/* The record, once the first step has set it up. boot_record() itself is in
 * flash, so the panic handler must not call it. */
static boot_record_t *s_record;

static void clear(void *p, size_t n)
{
    for (volatile uint8_t *b = p; n; n--) {
        *b++ = 0;
    }
}

static void copy(void *to, const void *from, size_t n)
{
    volatile uint8_t *t = to;
    for (const uint8_t *f = from; n; n--) {
        *t++ = *f++;
    }
}

static void save(boot_record_t *r)
{
    r->crc = boot_record_crc(r);
}

#ifdef BOOT_FAULT
#include <stdlib.h>
static void fault(const boot_record_t *r, uint32_t step)
{
    static const uint32_t f[3] = {BOOT_FAULT};
    if (step != f[0] || r->early_failures >= f[2]) {
        return;
    }
    if (f[1] == 1) {
        abort();
    }
    if (f[1] == 2) {
        *(volatile uint32_t *)4 = 1;
    }
    while (1) {
    }
}
#endif

static void begin(uint32_t step)
{
    boot_record_t *r = s_record;
    r->now.step = step;
    save(r);
#ifdef BOOT_FAULT
    fault(r, step);
#endif
}

void __real_esp_rtc_init(void);
void __wrap_esp_rtc_init(void)
{
    boot_record_t *r = boot_record();
    if (!boot_record_valid(r)) {
        clear(r, sizeof(*r)); /* power was cut, or the layout changed */
        r->magic = BOOT_RECORD_MAGIC;
    } else if (r->now.step != BOOT_STEP_NONE && r->now.step < BOOT_STEP_RUNNING) {
        copy(&r->last, &r->now, sizeof(r->last));
        r->last.reset = esp_rom_get_reset_reason(0);
        r->early_failures++;
    } else {
        r->early_failures = 0;
        clear(&r->last, sizeof(r->last));
    }
    clear(&r->now, sizeof(r->now));
    s_record = r;
    begin(BOOT_STEP_CLOCKS);
    __real_esp_rtc_init();
}

void __real_esp_mspi_pin_init(void);
void __wrap_esp_mspi_pin_init(void)
{
    begin(BOOT_STEP_FLASH);
    __real_esp_mspi_pin_init();
}

esp_err_t __real_esp_psram_chip_init(void);
esp_err_t __wrap_esp_psram_chip_init(void)
{
    begin(BOOT_STEP_PSRAM_CHIP);
    esp_err_t e = __real_esp_psram_chip_init();
    if (e != ESP_OK) {
        s_record->now.notes |= BOOT_NOTE_PSRAM_CHIP_FAILED;
        save(s_record);
    }
    return e;
}

esp_err_t __real_esp_psram_init(void);
esp_err_t __wrap_esp_psram_init(void)
{
    begin(BOOT_STEP_PSRAM_MAP);
    return __real_esp_psram_init();
}

bool __real_esp_psram_extram_test(void);
bool __wrap_esp_psram_extram_test(void)
{
    begin(BOOT_STEP_PSRAM_TEST);
    bool ok = __real_esp_psram_extram_test();
    if (ok) {
        begin(BOOT_STEP_SYSTEM);
    } else {
        s_record->now.notes |= BOOT_NOTE_PSRAM_TEST_FAILED;
        save(s_record);
    }
    return ok;
}

static void note(uint32_t notes)
{
    if (s_record) {
        s_record->now.notes |= notes;
        save(s_record);
    }
}

static bool brownout_low(void)
{
    return REG_READ(RTC_CNTL_BROWN_OUT_REG) & RTC_CNTL_BROWN_OUT_DET;
}

/*
 * The brownout detector can be stuck at "low" after a flash over USB, with
 * the supply as it should be. It then restarts the chip as soon as its
 * interrupt is on, and as that restart does not reset the detector, forever.
 * Taking it through its threshold levels frees it. With a supply that is
 * really low it says "low" again at the configured level, and ESP-IDF
 * restarts the chip as it should.
 */
static void free_brownout_detector(void)
{
    for (int level = 0; level <= CONFIG_ESP_BROWNOUT_DET_LVL; level++) {
        esp_rom_regi2c_write_mask(I2C_BOD, I2C_BOD_HOSTID, I2C_BOD_THRESHOLD,
                                  I2C_BOD_THRESHOLD_MSB, I2C_BOD_THRESHOLD_LSB, level);
        esp_rom_delay_us(1000);
    }
}

void __real_esp_brownout_init(void);
void __wrap_esp_brownout_init(void)
{
    uint32_t n = BOOT_NOTE_BROWNOUT_ARMING;
    if (REG_READ(RTC_CNTL_INT_RAW_REG) & RTC_CNTL_BROWN_OUT_INT_RAW) {
        n |= BOOT_NOTE_BROWNOUT_PENDING;
    }
    if (brownout_low()) {
        n |= BOOT_NOTE_BROWNOUT_LOW;
        free_brownout_detector();
        if (!brownout_low()) {
            n |= BOOT_NOTE_BROWNOUT_FREED;
        }
    }
    note(n);
    __real_esp_brownout_init(); /* its interrupt can restart the chip in here */
    note(BOOT_NOTE_BROWNOUT_ARMED);
}

/*
 * The bootloader and the application each start the same USB driver on the
 * same hardware. If the computer is in the middle of getting to know the
 * device when the application takes over, the rest of the answer it is
 * waiting for never comes, and the port is missing or dead until the board
 * is unplugged. So leave the bus first, for long enough to be noticed: the
 * computer starts again from nothing.
 *
 * Except after a software restart, which keeps the connection on purpose
 * (esp_usb_console_before_restart). The data endpoint alone does not tell:
 * it is on before the computer is done.
 */
#define USB_DATA_IN_EP 4
#define USB_EP_ACTIVE BIT(15) /* DIEPCTL.USBActEP */
#define USB_LEAVE_US 20000
static void leave_usb_bus(void)
{
    if (esp_rom_get_reset_reason(0) == RESET_REASON_CPU0_SW &&
        (USB0.in_ep_reg[USB_DATA_IN_EP].diepctl & USB_EP_ACTIVE)) {
        return;
    }
    USB0.dctl |= USB_SFTDISCON;
    esp_rom_delay_us(USB_LEAVE_US);
}

esp_err_t __real_esp_usb_console_init(void);
esp_err_t __wrap_esp_usb_console_init(void)
{
    note(BOOT_NOTE_USB_STARTING);
    leave_usb_bus();
    esp_err_t e = __real_esp_usb_console_init();
    USB0.dctl &= ~USB_SFTDISCON; /* back on the bus */
    note(BOOT_NOTE_USB_STARTED);
    return e;
}

/* The two functions that restart the chip without a panic. A panic ends in
 * the second as well, after it was recorded: the first reason stays. */
static void restarting(const char *what, uint32_t caller)
{
    boot_record_t *r = s_record;
    if (!r || !boot_record_valid(r) || r->now.step == BOOT_STEP_RUNNING ||
        r->now.ended != BOOT_END_UNKNOWN) {
        return;
    }
    boot_start_t *s = &r->now;
    s->ended = BOOT_END_RESTART;
    /* A windowed-call return address: its top two bits are not the PC's. */
    s->pc = (caller & 0x3fffffffu) | 0x40000000u;
    s->cause = REG_READ(RTC_CNTL_INT_RAW_REG);
    s->vaddr = REG_READ(RTC_CNTL_BROWN_OUT_REG);
    size_t i = 0;
    for (; i < sizeof(s->text) - 1 && what[i]; i++) {
        s->text[i] = what[i];
    }
    s->text[i] = 0;
    save(r);
}

void __real_esp_rom_software_reset_system(void);
void __wrap_esp_rom_software_reset_system(void)
{
    static DRAM_ATTR const char what[] = "software_reset_system";
    restarting(what, (uint32_t)__builtin_return_address(0));
    __real_esp_rom_software_reset_system();
}

void __real_esp_restart_noos(void) __attribute__((noreturn));
void __wrap_esp_restart_noos(void)
{
    static DRAM_ATTR const char what[] = "esp_restart_noos";
    restarting(what, (uint32_t)__builtin_return_address(0));
    __real_esp_restart_noos();
}

void __real_esp_panic_handler(panic_info_t *info);
void __wrap_esp_panic_handler(panic_info_t *info)
{
    boot_record_t *r = s_record;
    if (r && boot_record_valid(r) && r->now.step != BOOT_STEP_RUNNING) {
        boot_start_t *s = &r->now;
        s->ended = BOOT_END_PANIC;
        s->pc = (uint32_t)info->addr;
        const char *why = g_panic_abort ? g_panic_abort_details : info->reason;
        if (!g_panic_abort && info->frame) {
            const XtExcFrame *f = info->frame;
            s->cause = f->exccause;
            s->vaddr = f->excvaddr;
        }
        size_t i = 0;
        /* Only text in internal RAM: the flash cache may be off. */
        for (; g_panic_abort && why && i < sizeof(s->text) - 1 && why[i]; i++) {
            s->text[i] = why[i];
        }
        if (i == 0) {
            copy(s->text, "exception", 10);
        }
        save(r);
    }
    __real_esp_panic_handler(info);
}

/* From main(): this start succeeded. Returns how many before it died early,
 * and copies the last of those and this start's notes. */
uint32_t boot_recorder_running(boot_start_t *last, uint32_t *notes)
{
    boot_record_t *r = s_record;
    uint32_t n = boot_record_valid(r) ? r->early_failures : 0;
    copy(last, &r->last, sizeof(*last));
    *notes = r->now.notes;
    begin(BOOT_STEP_RUNNING);
    return n;
}

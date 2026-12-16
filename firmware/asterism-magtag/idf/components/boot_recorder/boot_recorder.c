/*
 * Notes each early startup step in the startup record (boot_record.h), and
 * the reason if one panics. On the ESP32-S2 nothing the application prints
 * before its USB console starts is visible, a panic included.
 *
 * ESP-IDF has no hooks here, so the linker routes its own calls through the
 * __wrap_ functions below (`--wrap`, in ../../../build.rs). Each does what
 * the original does; none changes the result.
 */
#include <stdbool.h>
#include <stdint.h>
#include "boot_record.h"
#include "esp_err.h"
#include "esp_private/panic_internal.h"
#include "esp_rom_sys.h"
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

void __real_esp_panic_handler(panic_info_t *info);
void __wrap_esp_panic_handler(panic_info_t *info)
{
    boot_record_t *r = s_record;
    if (r && boot_record_valid(r) && r->now.step != BOOT_STEP_RUNNING) {
        boot_start_t *s = &r->now;
        s->panicked = 1;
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
 * and copies the last of those. */
uint32_t boot_recorder_running(boot_start_t *last)
{
    boot_record_t *r = s_record;
    uint32_t n = boot_record_valid(r) ? r->early_failures : 0;
    copy(last, &r->last, sizeof(*last));
    begin(BOOT_STEP_RUNNING);
    return n;
}

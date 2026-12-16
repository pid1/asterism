/*
 * Bootloader hook: if the application died before its USB console existed,
 * say where and why. During a fast restart loop this is the only part of
 * the firmware that can still print over USB.
 *
 * Only reads the record: the application keeps it (boot_recorder.c), so an
 * older bootloader loses the report but nothing else.
 */
#include "boot_record.h"
#include "esp_log.h"
#include "esp_rom_sys.h"

static const char *TAG = "boot_report";

/* Makes the linker take this file (the hooks it replaces are weak). */
void bootloader_hooks_include(void)
{
}

static const char *step_name(uint32_t step)
{
    switch (step) {
    case BOOT_STEP_CLOCKS:     return "clocks";
    case BOOT_STEP_FLASH:      return "flash";
    case BOOT_STEP_PSRAM_CHIP: return "PSRAM detection";
    case BOOT_STEP_PSRAM_MAP:  return "PSRAM mapping";
    case BOOT_STEP_PSRAM_TEST: return "PSRAM test";
    case BOOT_STEP_SYSTEM:     return "system start";
    default:                   return "unknown";
    }
}

void bootloader_after_init(void)
{
    const boot_record_t *r = boot_record();
    if (!boot_record_valid(r) || r->now.step == BOOT_STEP_NONE || r->now.step >= BOOT_STEP_RUNNING) {
        return;
    }
    const boot_start_t *s = &r->now; /* not yet moved to `last` */
    ESP_LOGE(TAG, "the last start died in step %u (%s), %u in a row; reset reason %u, notes %u",
             (unsigned)s->step, step_name(s->step), (unsigned)r->early_failures + 1,
             (unsigned)esp_rom_get_reset_reason(0), (unsigned)s->notes);
    if (s->panicked == BOOT_END_RESTART) {
        ESP_LOGE(TAG, "restarted by %s, called from 0x%08x; RTC interrupts 0x%08x, brownout 0x%08x",
                 s->text, (unsigned)s->pc, (unsigned)s->cause, (unsigned)s->vaddr);
    } else if (s->panicked) {
        /* Always ended with a 0 by the recorder; ROM printf has no "%.*s". */
        ESP_LOGE(TAG, "panic: %s; pc 0x%08x cause %u vaddr 0x%08x", s->text, (unsigned)s->pc,
                 (unsigned)s->cause, (unsigned)s->vaddr);
    } else {
        ESP_LOGE(TAG, "no panic was recorded or restart call was recorded (a watchdog, a power dip, or the chip hung)");
    }
}

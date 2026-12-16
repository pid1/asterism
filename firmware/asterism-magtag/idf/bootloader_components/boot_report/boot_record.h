/*
 * The startup record of the MagTag (ESP32-S2): how far the last start got,
 * and why it ended if it died before the USB console existed.
 *
 * It lives in ESP-IDF's "custom" part of the retained RTC memory, which the
 * bootloader and the application see at the same address. It survives every
 * kind of restart, but not a power cut or the Reset button.
 */
#pragma once

#include <stddef.h>
#include <stdint.h>
#include "bootloader_common.h"
#include "esp_rom_crc.h"
#include "sdkconfig.h"

#define BOOT_RECORD_MAGIC 0x42524331u /* "BRC1": change with the layout */

/* Steps of an application start, in order. Append only. */
enum {
    BOOT_STEP_NONE = 0,
    BOOT_STEP_CLOCKS,       /* power and clocks */
    BOOT_STEP_FLASH,        /* flash pins, chip and mapping */
    BOOT_STEP_PSRAM_CHIP,   /* PSRAM detection */
    BOOT_STEP_PSRAM_MAP,    /* PSRAM mapping */
    BOOT_STEP_PSRAM_TEST,   /* PSRAM memory test */
    BOOT_STEP_SYSTEM,       /* heap, console, FreeRTOS, up to main() */
    BOOT_STEP_RUNNING,      /* main() was reached */
};

/* Results noted along the way (flags). */
#define BOOT_NOTE_PSRAM_CHIP_FAILED 1u
#define BOOT_NOTE_PSRAM_TEST_FAILED 2u
#define BOOT_NOTE_BROWNOUT_ARMING 4u  /* setting up the brownout detector */
#define BOOT_NOTE_BROWNOUT_ARMED 8u   /* it returned */
#define BOOT_NOTE_USB_STARTING 16u    /* setting up the USB console */
#define BOOT_NOTE_USB_STARTED 32u     /* it returned */
/* The brownout detector as the last start left it, before it is set up. */
#define BOOT_NOTE_BROWNOUT_PENDING 64u /* its interrupt was already raised */
#define BOOT_NOTE_BROWNOUT_LOW 128u    /* it already said "low" */
#define BOOT_NOTE_BROWNOUT_FREED 256u  /* and no longer did after a sweep: it was stuck */

/* Values of `ended`. */
#define BOOT_END_UNKNOWN 0u
#define BOOT_END_PANIC 1u
#define BOOT_END_RESTART 2u /* a restart function was called, without a panic */

typedef struct {
    uint32_t step;       /* the last step begun */
    uint32_t notes;      /* BOOT_NOTE_* */
    uint32_t reset;      /* what ended this start: the next start's reset reason (ROM numbering) */
    uint32_t ended;      /* BOOT_END_*: where the fields below come from */
    uint32_t pc;         /* of the panic, or the restart function's caller */
    uint32_t cause;      /* panic: EXCCAUSE. Restart: RTC_CNTL_INT_RAW_REG */
    uint32_t vaddr;      /* panic: EXCVADDR. Restart: RTC_CNTL_BROWN_OUT_REG */
    char text[40];       /* the panic's reason, or the restart function */
} boot_start_t;

typedef struct {
    uint32_t magic;
    uint32_t early_failures; /* starts in a row that died before main() */
    boot_start_t now;        /* this start */
    boot_start_t last;       /* the last start that died early */
    uint32_t crc;            /* over everything above */
} boot_record_t;

_Static_assert(sizeof(boot_record_t) <= CONFIG_BOOTLOADER_CUSTOM_RESERVE_RTC_SIZE,
               "raise CONFIG_BOOTLOADER_CUSTOM_RESERVE_RTC_SIZE");

static inline __attribute__((always_inline)) boot_record_t *boot_record(void)
{
    return (boot_record_t *)bootloader_common_get_rtc_retain_mem()->custom;
}

static inline __attribute__((always_inline)) uint32_t boot_record_crc(const boot_record_t *r)
{
    return esp_rom_crc32_le(0, (const uint8_t *)r, offsetof(boot_record_t, crc));
}

static inline __attribute__((always_inline)) int boot_record_valid(const boot_record_t *r)
{
    return r->magic == BOOT_RECORD_MAGIC && r->crc == boot_record_crc(r);
}

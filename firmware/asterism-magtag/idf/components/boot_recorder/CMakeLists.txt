idf_component_register(SRCS "boot_recorder.c"
                       INCLUDE_DIRS "." "../../bootloader_components/boot_report"
                       REQUIRES bootloader_support esp_rom esp_system esp_psram esp_hw_support xtensa
                       LDFRAGMENTS "linker.lf")
# Tests only: ASTERISM_BOOT_FAULT=<step>:<kind>:<times> makes that many starts
# in a row fail in a step (2 to 6); kind 1 aborts, 2 crashes, 3 hangs.
if(DEFINED ENV{ASTERISM_BOOT_FAULT})
    string(REPLACE ":" "," fault "$ENV{ASTERISM_BOOT_FAULT}")
    target_compile_definitions(${COMPONENT_LIB} PRIVATE "BOOT_FAULT=${fault}")
endif()

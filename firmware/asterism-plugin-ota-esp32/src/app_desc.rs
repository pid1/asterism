//! The app descriptor (`esp_app_desc_t`) with the crate version.
//!
//! ESP-IDF's own descriptor carries `PROJECT_VER`, which for these builds is
//! a `git describe` string, not the release version. An update's signed
//! manifest names a version, and the board checks that the image inside
//! says the same ([`asterism_plugin_ota::image::app_version`]), so each
//! board binary defines the descriptor with its crate version instead
//! ([`app_desc!`](crate::app_desc)). ESP-IDF's definition is weak, so this
//! one replaces it. Build time and date are left empty (as ESP-IDF's own
//! reproducible-build option does), and the ELF hash is left for the image
//! tool to fill.

use esp_idf_svc::sys;

const fn text<const N: usize>(s: &str) -> [core::ffi::c_char; N] {
    let b = s.as_bytes();
    assert!(b.len() < N, "app descriptor text too long");
    let mut out = [0 as core::ffi::c_char; N];
    let mut i = 0;
    while i < b.len() {
        out[i] = b[i] as core::ffi::c_char;
        i += 1;
    }
    out
}

/// The descriptor for a binary named `name` at `version`.
pub const fn descriptor(version: &str, name: &str) -> sys::esp_app_desc_t {
    sys::esp_app_desc_t {
        magic_word: sys::ESP_APP_DESC_MAGIC_WORD,
        secure_version: 0,
        reserv1: [0; 2],
        version: text(version),
        project_name: text(name),
        time: [0; 16],
        date: [0; 16],
        idf_ver: text(sys::const_format::formatcp!(
            "v{}.{}.{}",
            sys::ESP_IDF_VERSION_MAJOR,
            sys::ESP_IDF_VERSION_MINOR,
            sys::ESP_IDF_VERSION_PATCH
        )),
        app_elf_sha256: [0; 32],
        min_efuse_blk_rev_full: sys::CONFIG_ESP_EFUSE_BLOCK_REV_MIN_FULL as u16,
        max_efuse_blk_rev_full: sys::CONFIG_ESP_EFUSE_BLOCK_REV_MAX_FULL as u16,
        // log2 of the MMU page size, as ESP-IDF computes it.
        mmu_page_size: (31 - sys::CONFIG_MMU_PAGE_SIZE.leading_zeros()) as u8,
        reserv3: [0; 3],
        reserv2: [0; 18],
    }
}

/// Defines the binary's `esp_app_desc` with its crate version and name.
/// Invoke once, in the board crate's `main.rs`.
#[macro_export]
macro_rules! app_desc {
    () => {
        #[no_mangle]
        #[used]
        #[link_section = ".rodata_desc"]
        #[allow(non_upper_case_globals)]
        pub static esp_app_desc: ::esp_idf_svc::sys::esp_app_desc_t =
            $crate::app_desc::descriptor(env!("CARGO_PKG_VERSION"), env!("CARGO_PKG_NAME"));
    };
}

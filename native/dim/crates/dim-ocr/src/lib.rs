pub mod args;
pub mod contract;
pub mod helper;
pub mod platform;
pub mod plugin;

#[cfg(target_os = "macos")]
mod pdf;
#[cfg(target_os = "macos")]
mod vision;

pub use args::HelperArguments;
pub use contract::{
    Document, DocumentText, EXIT_INTERNAL_ERROR, EXIT_SUCCESS, EXIT_TYPED_ERROR, HelperError,
    HelperErrorCode, MAX_ARTIFACT_BYTES, MAX_INPUT_BYTES, MAX_PAGE_PIXELS, MAX_PDF_PAGES,
    OutputMode, PAGE_IMAGE_PREFIX, Page, PageText, RESULT_FILE, Region, TEXT_FILE, page_image_name,
    read_pages,
};
pub use helper::{helper_main, helper_main_with_budget};
pub use platform::{
    APPLE_VISION_MODEL, APPLE_VISION_PROVIDER, apple_vision_available, macos_version,
};
pub use plugin::{
    DescriptionTarget, HELPER_CONTRACT, HelperDescription, HelperVersion, PLUGIN_MODEL,
    PLUGIN_PROVIDER,
};

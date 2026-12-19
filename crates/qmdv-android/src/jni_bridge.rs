//! JNI surface used by `dev.qmdv.app.NativeBridge`.
//!
//! Only compiled on Android. Every entry point is wrapped in
//! [`std::panic::catch_unwind`] so a rendering bug can never unwind across the
//! FFI boundary (which is undefined behaviour and kills the app process).

#![allow(non_snake_case)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyteArray, jint, jstring};

/// Read a Java string, replacing failures with an empty string.
///
/// A failed `get_string` can leave a pending Java exception; it must be cleared
/// before any further JNI call, otherwise the next call returns immediately
/// with the exception still pending (and the app sees a `RuntimeException`).
fn read_string(env: &mut JNIEnv<'_>, value: &JString<'_>) -> String {
    match env.get_string(value) {
        Ok(string) => String::from(string),
        Err(_) => {
            clear_exception(env);
            String::new()
        }
    }
}

/// Drop a pending Java exception, if any. Never panics.
fn clear_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

/// Allocate a Java string, returning a null pointer when allocation fails.
fn new_string(env: &mut JNIEnv<'_>, value: String) -> jstring {
    match env.new_string(value) {
        Ok(string) => string.into_raw(),
        Err(_) => {
            clear_exception(env);
            std::ptr::null_mut()
        }
    }
}

/// `NativeBridge.renderMarkdownJson(markdown, dark)` → `{ "html": …, "toc": [… ] }`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_renderMarkdownJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    markdown: JString<'local>,
    dark: jboolean,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let markdown = read_string(&mut env, &markdown);
        crate::html_render::render_markdown_json(&markdown, dark != 0)
    }));
    match result {
        Ok(json) => new_string(&mut env, json),
        Err(_) => new_string(
            &mut env,
            "{\"error\":\"render failed\",\"html\":\"\",\"toc\":[]}".to_owned(),
        ),
    }
}

/// `NativeBridge.renderMarkdownJsonWithTabWidth(markdown, dark, tabWidth)` → JSON.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_renderMarkdownJsonWithTabWidth<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    markdown: JString<'local>,
    dark: jboolean,
    tab_width: jint,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let markdown = read_string(&mut env, &markdown);
        let width = usize::try_from(tab_width).unwrap_or(qmdv_core::settings::TAB_WIDTH_DEFAULT);
        crate::html_render::render_markdown_json_with_tab_width(&markdown, dark != 0, width)
    }));
    match result {
        Ok(json) => new_string(&mut env, json),
        Err(_) => new_string(
            &mut env,
            "{\"error\":\"render failed\",\"html\":\"\",\"toc\":[]}".to_owned(),
        ),
    }
}

/// `NativeBridge.renderCodeHtml(source, filename, dark)` → complete HTML page.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_renderCodeHtml<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    source: JString<'local>,
    filename: JString<'local>,
    dark: jboolean,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let source = read_string(&mut env, &source);
        let filename = read_string(&mut env, &filename);
        crate::html_render::render_code(&source, &filename, dark != 0)
    }));
    match result {
        Ok(html) => new_string(&mut env, html),
        Err(_) => new_string(&mut env, String::new()),
    }
}

/// `NativeBridge.renderCodeHtmlWithTabWidth(source, filename, dark, tabWidth)` → HTML.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_renderCodeHtmlWithTabWidth<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    source: JString<'local>,
    filename: JString<'local>,
    dark: jboolean,
    tab_width: jint,
) -> jstring {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let source = read_string(&mut env, &source);
        let filename = read_string(&mut env, &filename);
        let width = usize::try_from(tab_width).unwrap_or(qmdv_core::settings::TAB_WIDTH_DEFAULT);
        crate::html_render::render_code_with_tab_width(&source, &filename, dark != 0, width)
    }));
    match result {
        Ok(html) => new_string(&mut env, html),
        Err(_) => new_string(&mut env, String::new()),
    }
}

/// `NativeBridge.toggleTaskCheckbox(rawBytes, byteOffset, checked)` → updated bytes or null.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_toggleTaskCheckbox<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    raw_bytes: JByteArray<'local>,
    byte_offset: jint,
    checked: jboolean,
) -> jbyteArray {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let offset = usize::try_from(byte_offset).ok()?;
        let bytes = match env.convert_byte_array(&raw_bytes) {
            Ok(bytes) => bytes,
            Err(_) => {
                clear_exception(&mut env);
                return None;
            }
        };
        qmdv_core::toggle_task_checkbox_bytes(&bytes, offset, checked != 0)
    }));
    match result {
        Ok(Some(updated)) => match env.byte_array_from_slice(&updated) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                clear_exception(&mut env);
                std::ptr::null_mut()
            }
        },
        _ => std::ptr::null_mut(),
    }
}

/// `NativeBridge.version()` → qmdv version string.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_version<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let version = catch_unwind(AssertUnwindSafe(crate::html_render::version)).unwrap_or("unknown");
    new_string(&mut env, version.to_owned())
}

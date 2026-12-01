//! JNI surface used by `dev.qmdv.app.NativeBridge`.
//!
//! Only compiled on Android. Every entry point is wrapped in
//! [`std::panic::catch_unwind`] so a rendering bug can never unwind across the
//! FFI boundary (which is undefined behaviour and kills the app process).

#![allow(non_snake_case)]

use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jstring};
use jni::JNIEnv;

/// Read a Java string, replacing failures with an empty string.
fn read_string(env: &mut JNIEnv<'_>, value: &JString<'_>) -> String {
    env.get_string(value).map(String::from).unwrap_or_default()
}

/// Allocate a Java string, returning a null pointer when allocation fails.
fn new_string(env: &mut JNIEnv<'_>, value: String) -> jstring {
    match env.new_string(value) {
        Ok(string) => string.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// `NativeBridge.renderMarkdownJson(markdown, dark)` → `{ "html": …, "toc": [… ] }`.
#[no_mangle]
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

/// `NativeBridge.renderCodeHtml(source, filename, dark)` → complete HTML page.
#[no_mangle]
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

/// `NativeBridge.version()` → qmdv version string.
#[no_mangle]
pub extern "system" fn Java_dev_qmdv_app_NativeBridge_version<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    new_string(&mut env, crate::html_render::version().to_owned())
}

# qmdv uses reflection only for JNI (NativeBridge). Keep the bridge class.
-keep class dev.qmdv.app.NativeBridge { *; }

# Native method names are resolved by JNI symbol lookup at runtime.
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}

# Only `QmdvClipboard.copy` is exposed to the WebView via addJavascriptInterface.
-keepclassmembers class dev.qmdv.app.ClipboardBridge {
    @android.webkit.JavascriptInterface <methods>;
}

# qmdv uses reflection only for JNI (NativeBridge). Keep the bridge class.
-keep class dev.qmdv.app.NativeBridge { *; }

# Native method names are resolved by JNI symbol lookup at runtime.
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}

# QmdvClipboard.copy and QmdvHost (LightboxBridge) are exposed to the WebView
# via addJavascriptInterface. R8 removes the annotation (and then the method)
# unless both the annotation and the bridge classes are kept.
-keepattributes RuntimeVisibleAnnotations,*Annotation*
-keep class dev.qmdv.app.ClipboardBridge { *; }
-keep class dev.qmdv.app.MainActivity$LightboxBridge { *; }
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}

# Preserve JNI bridge entry points and native callback signature under R8/ProGuard.
-keep class com.elomar3.sc25host.nativebridge.Sc25HostNative { *; }
-keepclasseswithmembernames,includedescriptorclasses class com.elomar3.sc25host.nativebridge.Sc25HostNative {
    native <methods>;
}
-keep interface com.elomar3.sc25host.nativebridge.StatusCallback { *; }
-keep class * implements com.elomar3.sc25host.nativebridge.StatusCallback {
    public void onStatusJson(java.lang.String);
}

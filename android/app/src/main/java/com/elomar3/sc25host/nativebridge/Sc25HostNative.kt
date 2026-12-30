package com.elomar3.sc25host.nativebridge

object Sc25HostNative {
    @Volatile
    private var loaded: Boolean = false

    @Synchronized
    fun ensureLoaded(): Boolean {
        if (loaded) return true
        return try {
            System.loadLibrary("sc25_host_jni")
            loaded = true
            true
        } catch (_: UnsatisfiedLinkError) {
            false
        }
    }

    @JvmStatic
    external fun nativeStart(
        callback: StatusCallback,
        initialPublic: Boolean,
        initialPassword: String?,
        localPort: Int,
    ): Boolean

    @JvmStatic
    external fun nativeSetPublic(isPublic: Boolean): Boolean

    @JvmStatic
    external fun nativeSetPublicPassword(password: String?): Boolean

    @JvmStatic
    external fun nativeStop()
}

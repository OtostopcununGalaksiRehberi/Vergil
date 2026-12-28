# Vergil ProGuard / R8 rules
-keepattributes *Annotation*, InnerClasses
-dontnote kotlinx.serialization.AnnotationsKt

-keepclassmembers class kotlinx.serialization.json.** {
    *** Companion;
}
-keepclasseswithmembers class kotlinx.serialization.json.** {
    kotlinx.serialization.KSerializer serializer(...);
}
-keep,includedescriptorclasses class io.github.osgalaksirehberi.vergil.data.model.**$$serializer { *; }
-keepclassmembers class io.github.osgalaksirehberi.vergil.data.model.** {
    *** Companion;
}
-keepclasseswithmembers class io.github.osgalaksirehberi.vergil.data.model.** {
    kotlinx.serialization.KSerializer serializer(...);
}

# JNA & UniFFI native bindings
-keep class com.sun.jna.** { *; }
-keepclassmembers class * extends com.sun.jna.** { *; }
-keep class * implements com.sun.jna.Library { *; }
-keep class * implements com.sun.jna.Callback { *; }
-dontwarn com.sun.jna.**

-keep class uniffi.vergil_mobile_ffi.** { *; }
-keepclassmembers class uniffi.vergil_mobile_ffi.** { *; }

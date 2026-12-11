# JSON DTOs and API envelopes are instantiated by name/reflection in release builds.
-keep class !com.workbuddy.control.model.DemoFixtures, !com.workbuddy.control.model.PreviewFixtures, com.workbuddy.control.model.** { *; }
-keep class com.workbuddy.control.network.** { *; }

# OkHttp/Okio and the SSE client expose optional platform integrations.
-keep class okhttp3.** { *; }
-keep class okio.** { *; }
-dontwarn okhttp3.**
-dontwarn okio.**

# JCA providers and SPAKE2/P-256 entry points must survive shrinking.
-keep class com.workbuddy.control.security.** { *; }
-keep class org.json.** { *; }
-keepclassmembers class * {
    @javax.crypto.* <methods>;
}
-keepclasseswithmembers class * {
    public static final ** INSTANCE;
}
-keepattributes *Annotation*, Signature, InnerClasses, EnclosingMethod

# Compose runtime and generated lambdas.
-keep class androidx.compose.runtime.** { *; }
-keep class androidx.compose.ui.** { *; }
-keep class androidx.compose.material3.** { *; }
-dontwarn androidx.compose.**


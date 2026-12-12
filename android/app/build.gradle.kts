import org.gradle.api.tasks.testing.Test

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val robolectricRuntime14 by configurations.creating
val robolectricRuntime15 by configurations.creating
val releaseKeystore = rootProject.layout.projectDirectory.file(".toolchain/workbuddy-release.jks").asFile
val debugKeystore = rootProject.layout.projectDirectory.file(".toolchain/workbuddy-debug.jks").asFile

android {
    namespace = "com.workbuddy.control"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.workbuddy.control"
        minSdk = 26
        targetSdk = 35
        versionCode = 6
        versionName = "3.2.1"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    flavorDimensions += "mode"

    productFlavors {
        create("prod") {
            dimension = "mode"
            isDefault = true
            buildConfigField("Boolean", "DEMO_MODE", "false")
        }
        create("demo") {
            dimension = "mode"
            applicationIdSuffix = ".demo"
            versionNameSuffix = "-demo"
            buildConfigField("Boolean", "DEMO_MODE", "true")
        }
    }

    signingConfigs {
        create("localRelease") {
            if (releaseKeystore.exists()) {
                storeFile = releaseKeystore
                storePassword = "workbuddy-local-release"
                keyAlias = "workbuddy-release"
                keyPassword = "workbuddy-local-release"
            }
        }
        create("localDebug") {
            if (debugKeystore.exists()) {
                storeFile = debugKeystore
                storePassword = "android"
                keyAlias = "androiddebugkey"
                keyPassword = "android"
            }
        }
    }

    buildTypes {
        debug {
            if (debugKeystore.exists()) {
                signingConfig = signingConfigs.getByName("localDebug")
            }
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            if (releaseKeystore.exists()) {
                signingConfig = signingConfigs.getByName("localRelease")
            }
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    lint {
        warningsAsErrors = true
        // Dependency update notices are version advisories, not source defects.
        disable += "GradleDependency"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    packaging {
        resources {
            excludes += "/META-INF/{AL2.0,LGPL2.1}"
        }
    }

    testOptions {
        unitTests {
            isIncludeAndroidResources = true
        }
    }
}

tasks.withType<Test>().configureEach {
    val toolchain = rootProject.layout.projectDirectory.dir(".toolchain")
    val robolectricDeps = toolchain.dir("robolectric-deps").asFile
    val testHome = toolchain.dir("test-home").asFile
    val testTmp = toolchain.dir("tmp").asFile
    doFirst {
        robolectricDeps.mkdirs()
        testHome.mkdirs()
        testTmp.mkdirs()
    }
    dependsOn("prepareRobolectricRuntime")
    systemProperty("robolectric.dependency.dir", robolectricDeps.absolutePath)
    systemProperty("user.home", testHome.absolutePath)
    systemProperty("java.io.tmpdir", testTmp.absolutePath)
    systemProperty("http.nonProxyHosts", "localhost|127.*|[::1]")
    systemProperty("https.nonProxyHosts", "localhost|127.*|[::1]")
    val proxyHost = providers.gradleProperty("workbuddy.proxyHost")
        .orElse(providers.environmentVariable("WORKBUDDY_PROXY_HOST"))
        .orNull
        ?.trim()
        ?.takeIf { it.isNotEmpty() }
    val proxyPort = providers.gradleProperty("workbuddy.proxyPort")
        .orElse(providers.environmentVariable("WORKBUDDY_PROXY_PORT"))
        .orNull
        ?.trim()
        ?.toIntOrNull()
    if (proxyHost != null && proxyPort != null) {
        systemProperty("http.proxyHost", proxyHost)
        systemProperty("http.proxyPort", proxyPort.toString())
        systemProperty("https.proxyHost", proxyHost)
        systemProperty("https.proxyPort", proxyPort.toString())
    }
    maxHeapSize = "2g"
}

tasks.register<Copy>("prepareRobolectricRuntime") {
    from(robolectricRuntime14, robolectricRuntime15)
    into(rootProject.layout.projectDirectory.dir(".toolchain/robolectric-deps"))
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    androidTestImplementation(platform("androidx.compose:compose-bom:2024.12.01"))
    testImplementation(platform("androidx.compose:compose-bom:2024.12.01"))

    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.activity:activity-compose:1.10.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")

    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("com.squareup.okhttp3:okhttp-sse:4.12.0")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.jetbrains.kotlin:kotlin-test-junit:2.0.21")
    testImplementation("org.json:json:20240303")
    testImplementation("org.robolectric:robolectric:4.14.1")
    testImplementation("androidx.test:core-ktx:1.6.1")
    testImplementation("androidx.test.ext:junit:1.2.1")
    testImplementation("androidx.compose.ui:ui-test-junit4")

    robolectricRuntime14("org.robolectric:android-all-instrumented:14-robolectric-10818077-i7")
    robolectricRuntime15("org.robolectric:android-all-instrumented:15-robolectric-12650502-i7")

    debugImplementation("androidx.compose.ui:ui-test-manifest")
    debugImplementation("androidx.compose.ui:ui-tooling")
}


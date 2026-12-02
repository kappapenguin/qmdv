plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// The repo root holds the single source of truth for the bundled (gzip source,
// uncompressed copy for the WebView) Mermaid / KaTeX assets. They are copied
// into the generated Android asset tree at build time; the ~6 MB copy never
// enters git (`android/app/build/` and the generated tree are ignored).
val repoRoot = rootProject.projectDir.parentFile
val bundledAssets = repoRoot.resolve("assets")
val generatedAssets = layout.buildDirectory.dir("generated/qmdvAssets")

// `Sync` (not `Copy`) so files removed from `assets/` cannot linger in the
// generated tree and end up in the APK.
val syncQmdvAssets by tasks.registering(Sync::class) {
    group = "qmdv"
    description = "Copies the pinned Mermaid/KaTeX assets next to the app assets."
    doFirst {
        val required = listOf(
            "mermaid/mermaid.min.js",
            "katex/katex.min.js",
            "katex/katex.min.css"
        )
        val missing = required.filterNot { bundledAssets.resolve(it).isFile }
        if (missing.isNotEmpty()) {
            throw GradleException(
                "Missing bundled asset(s) under ${bundledAssets}: ${missing.joinToString()}"
            )
        }
    }
    from(bundledAssets.resolve("mermaid")) {
        include("mermaid.min.js")
        into("mermaid")
    }
    from(bundledAssets.resolve("katex")) {
        include("katex.min.js", "katex.min.css", "fonts/**")
        into("katex")
    }
    into(generatedAssets)
}

android {
    namespace = "dev.qmdv.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.qmdv.app"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    testOptions {
        // Robolectric needs the merged resources/manifest to inflate the UI.
        unitTests.isIncludeAndroidResources = true
    }

    sourceSets["main"].assets.srcDir(generatedAssets)

    buildTypes {
        debug {
            isMinifyEnabled = false
        }
        release {
            // R8 keeps the APK small enough for low-storage devices. The JNI
            // entry points and the single exposed JS interface are protected by
            // `proguard-rules.pro`.
            isMinifyEnabled = true
            isShrinkResources = true
            // Personal distribution: sign the optimised release build with the
            // auto-generated debug keystore so it installs without extra setup.
            signingConfig = signingConfigs.getByName("debug")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    packaging {
        // The bundled JS/CSS are already compressed where it matters; keep the
        // assets verbatim so `WebViewAssetLoader` can serve them as-is.
        resources.excludes += setOf("META-INF/*.kotlin_module")
    }
}

dependencies {
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.recyclerview:recyclerview:1.3.2")
    implementation("androidx.documentfile:documentfile:1.0.1")
    implementation("androidx.webkit:webkit:1.11.0")
    implementation("com.google.android.material:material:1.12.0")

    // Fast JVM UI tests (no emulator): the same Activity logic under Robolectric.
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.robolectric:robolectric:4.14.1")
    testImplementation("androidx.test:core:1.6.1")
    testImplementation("androidx.test.ext:junit:1.2.1")

    // Instrumented tests run on a real device / emulator.
    androidTestImplementation("androidx.test:core:1.6.1")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test:rules:1.6.1")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.6.1")
}

// `preBuild` runs before asset merging, so the generated directory is fully
// populated when `mergeDebugAssets` reads it.
tasks.named("preBuild") {
    dependsOn(syncQmdvAssets)
}

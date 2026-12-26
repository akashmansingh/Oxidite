import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.kotlin.multiplatform)
    alias(libs.plugins.android.kotlin.multiplatform.library)
    alias(libs.plugins.compose.multiplatform)
    alias(libs.plugins.compose.compiler)
}

kotlin {
    // AGP 9 requires `com.android.kotlin.multiplatform.library` for KMP modules
    // (the legacy com.android.library + KMP combination is rejected).
    android {
        namespace = "org.oxidite.mobile.shared"
        // CMP 1.13 requires compileSdk 37.1.
        compileSdk {
            version = release(37) { minorApiLevel = 1 }
        }
        minSdk = 26

        compilerOptions {
            jvmTarget.set(JvmTarget.JVM_17)
        }

        // Host-side unit tests are opt-in with the Android-KMP plugin.
        withHostTestBuilder {}.configure {}
    }

    sourceSets {
        commonMain.dependencies {
            api(libs.compose.foundation)
            api(libs.compose.material3)
            api(libs.compose.ui)
        }
        commonTest.dependencies {
            implementation(kotlin("test"))
        }
        getByName("androidMain").dependencies {
            // The generated UniFFI bindings (see root buildRustBridge) use JNA.
            // Declared with `@aar`: the jar packaging ships no Android
            // libjnidispatch natives, only the AAR does.
            implementation("net.java.dev.jna:jna:${libs.versions.jna.get()}@aar")
            // SecureCredentialStore's EncryptedSharedPreferences implementation.
            implementation(libs.androidx.security.crypto)
        }
    }
}

// Ordering: the UniFFI bindings are generated sources under androidMain, so
// codegen must run before the Android compilation (and before any downstream
// assemble) or the generated bridge classes would be missing from the APK.
tasks.named("compileAndroidMain") {
    dependsOn(rootProject.tasks.named("generateKotlinBindings"))
}

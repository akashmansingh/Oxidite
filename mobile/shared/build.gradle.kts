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
    }
}

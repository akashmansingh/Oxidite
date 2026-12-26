plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.compose.compiler)
}

android {
    namespace = "org.oxidite.mobile"
    // CMP 1.13 requires compileSdk 37.1.
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }

    defaultConfig {
        applicationId = "org.oxidite.mobile"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation(project(":shared"))
    implementation(libs.androidx.activity.compose)
}

// Native libs are packaged by the app module, so the Rust bridge pipeline
// must complete before this module pre-builds.
tasks.named("preBuild") {
    dependsOn(rootProject.tasks.named("buildRustBridge"))
}

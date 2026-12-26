// Root build file: declares plugin versions for the subprojects, plus the
// Rust bridge pipeline (cargo-ndk + uniffi-bindgen) that produces the
// native libraries and Kotlin bindings the app ships with.
plugins {
    alias(libs.plugins.android.application) apply false
    alias(libs.plugins.android.kotlin.multiplatform.library) apply false
    alias(libs.plugins.kotlin.multiplatform) apply false
    alias(libs.plugins.compose.multiplatform) apply false
    alias(libs.plugins.compose.compiler) apply false
}

// ---------------------------------------------------------------------------
// Rust bridge pipeline
//
//   cargoBuildRustBridge -> syncRustLibs          -> androidApp/src/main/jniLibs/<abi>/
//                       -> generateKotlinBindings -> shared/src/androidMain/kotlin/
//
// Everything here is generated (see mobile/.gitignore) and reproducible via
// `gradlew buildRustBridge`. Bindings are generated from the Android cdylib:
// UniFFI reads its metadata statically from the library, no loading required.
// ---------------------------------------------------------------------------

// The `mobile/` project sits directly under the repository root, where the
// Cargo workspace lives.
val repoRoot = rootDir.parentFile

// Android ABI -> Rust target triple (the triples installed in phase M1).
val rustAbis = linkedMapOf(
    "arm64-v8a" to "aarch64-linux-android",
    "x86_64" to "x86_64-linux-android",
)

// Debug by default so `assembleDebug` stays fast. Release APKs build with
// -Poxidite.rustProfile=release.
val rustProfile = providers.gradleProperty("oxidite.rustProfile").orElse("debug").get()
require(rustProfile == "debug" || rustProfile == "release") {
    "oxidite.rustProfile must be 'debug' or 'release', got '$rustProfile'"
}
val rustArtifactDir = if (rustProfile == "release") "release" else "debug"

val cargoBuildRustBridge = tasks.register<Exec>("cargoBuildRustBridge") {
    group = "oxidite"
    description = "Cross-compiles oxidite-mobile-core for every Android ABI via cargo-ndk."
    workingDir = repoRoot
    // No declared outputs: tracking every workspace .rs file as Gradle inputs
    // would be brittle, and cargo is already incremental, so let cargo decide.
    outputs.upToDateWhen { false }
    commandLine(
        buildList {
            add("cargo")
            add("ndk")
            rustAbis.keys.forEach { abi -> add("-t"); add(abi) }
            add("build")
            add("-p")
            add("oxidite-mobile-core")
            if (rustProfile == "release") add("--release")
        },
    )
}

val syncRustLibs = tasks.register<Sync>("syncRustLibs") {
    group = "oxidite"
    description = "Copies the compiled cdylibs into androidApp/src/main/jniLibs/<abi>/."
    dependsOn(cargoBuildRustBridge)
    into(layout.projectDirectory.dir("androidApp/src/main/jniLibs"))
    rustAbis.forEach { (abi, triple) ->
        from(repoRoot.resolve("target/$triple/$rustArtifactDir")) {
            include("liboxidite_mobile_core.so")
            into(abi)
        }
    }
}

val generateKotlinBindings = tasks.register<Exec>("generateKotlinBindings") {
    group = "oxidite"
    description = "Generates the UniFFI Kotlin bindings for oxidite-mobile-core."
    workingDir = repoRoot
    dependsOn(cargoBuildRustBridge)
    commandLine(
        "uniffi-bindgen",
        "generate",
        "target/${rustAbis.values.first()}/$rustArtifactDir/liboxidite_mobile_core.so",
        "--language",
        "kotlin",
        // Deterministic output: ktlint is not part of this toolchain.
        "--no-format",
        "--out-dir",
        layout.projectDirectory.dir("shared/src/androidMain/kotlin").asFile.absolutePath,
    )
}

val buildRustBridge = tasks.register("buildRustBridge") {
    group = "oxidite"
    description = "Runs the full Rust bridge pipeline (native libs + Kotlin bindings)."
    dependsOn(syncRustLibs, generateKotlinBindings)
}

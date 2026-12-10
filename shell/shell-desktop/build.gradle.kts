import org.jetbrains.compose.desktop.application.dsl.TargetFormat

plugins {
    kotlin("jvm")
    kotlin("plugin.compose")
    id("org.jetbrains.compose")
}

kotlin {
    jvmToolchain(21)
}

dependencies {
    implementation(project(":shell-ui"))
    implementation(compose.desktop.currentOs)
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-swing:1.11.0")
    testImplementation(kotlin("test"))
}

// The end-to-end test drives the Rust Core built by `cargo build -p appd`.
tasks.test {
    systemProperty("appd.path", rootDir.resolve("../core/target/debug/appd").absolutePath)
}

compose.desktop {
    application {
        mainClass = "app.shell.desktop.MainKt"
        nativeDistributions {
            targetFormats(TargetFormat.Dmg, TargetFormat.Msi, TargetFormat.Deb, TargetFormat.Rpm)
            packageName = "proot-ide"
            packageVersion = "0.1.0"
            description = "Local-first, agent-first IDE"
            licenseFile.set(rootProject.file("../LICENSE"))
        }
    }
}

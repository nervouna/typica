plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "io.damao.typica"
    compileSdk = 35

    defaultConfig {
        applicationId = "io.damao.typica"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
    }

    val releaseKeystorePath = System.getenv("ANDROID_KEYSTORE_PATH")?.takeIf { it.isNotBlank() }
    val releaseKeystorePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")?.takeIf { it.isNotBlank() }
    val releaseKeyAlias = System.getenv("ANDROID_KEY_ALIAS")?.takeIf { it.isNotBlank() }
    val releaseKeyPassword = System.getenv("ANDROID_KEY_PASSWORD")?.takeIf { it.isNotBlank() }
    val hasReleaseSigning =
        releaseKeystorePath != null &&
            releaseKeystorePassword != null &&
            releaseKeyAlias != null &&
            releaseKeyPassword != null

    signingConfigs {
        create("release") {
            if (releaseKeystorePath != null &&
                releaseKeystorePassword != null &&
                releaseKeyAlias != null &&
                releaseKeyPassword != null
            ) {
                storeFile = file(releaseKeystorePath)
                storePassword = releaseKeystorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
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
    }

    testOptions {
        unitTests.all {
            it.systemProperty(
                "jna.library.path",
                project(":core-ffi").layout.buildDirectory.dir("host-native").get().asFile.absolutePath
            )
            it.testLogging {
                showStandardStreams = true
            }
        }
    }
}

dependencies {
    implementation(project(":core-ffi"))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.window)
    implementation(libs.androidx.media3.exoplayer)
    implementation(libs.androidx.media3.ui)
    implementation(libs.androidx.media3.common)
    implementation(libs.androidx.work.runtime.ktx)
    implementation(libs.androidx.biometric)
    implementation(libs.androidx.credentials)
    implementation(libs.androidx.credentials.play.services.auth)
    implementation(libs.androidx.fragment.ktx)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.graphics)
    implementation(libs.androidx.compose.ui.tooling.preview)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material3.window.size)
    implementation(libs.androidx.compose.material.icons.extended)
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(libs.junit)
    testImplementation(libs.jna)
    testImplementation(libs.kotlinx.coroutines.test)
}

val verifyAndroidJniLibs by tasks.registering {
    val jniDir = project(":core-ffi").layout.projectDirectory.dir("src/main/jniLibs")
    val requiredAbis = listOf("arm64-v8a", "armeabi-v7a", "x86_64")
    doLast {
        val missing = requiredAbis.filter { abi ->
            val soFile = jniDir.file("$abi/libtypica_ffi.so").asFile
            !soFile.isFile || soFile.length() == 0L
        }
        if (missing.isNotEmpty()) {
            throw GradleException(
                "Missing Android native libraries (libtypica_ffi.so) for ABIs ${missing.joinToString()} in ${jniDir.asFile.path}. " +
                    "Run android/scripts/build-rust-ffi.sh without host-only mode before assembling APKs."
            )
        }
    }
}

val androidPackagingTasks = setOf("assembleDebug", "assembleRelease", "bundleDebug", "bundleRelease")
tasks.matching {
    it.name in androidPackagingTasks
}.configureEach {
    dependsOn(verifyAndroidJniLibs)
}

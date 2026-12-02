import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

val releaseKeys = rootProject.file("key.properties").takeIf { it.exists() }
    ?: File(System.getProperty("user.home"), ".local/share/msv-signing/key.properties")

androidComponents.beforeVariants(androidComponents.selector().withBuildType("release")) {
    it.enable = releaseKeys.isFile
}

android {
    namespace = "org.msven.msv"
    compileSdk = 37 // flutter_local_notifications and androidx.core require 37
    ndkVersion = providers.gradleProperty("msv.ndkVersion").get()

    compileOptions {
        // flutter_local_notifications needs core library desugaring.
        isCoreLibraryDesugaringEnabled = true
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        // TODO: Specify your own unique Application ID (https://developer.android.com/studio/build/application-id.html).
        applicationId = "org.msven.msv"
        // You can update the following values to match your application needs.
        // For more information, see: https://flutter.dev/to/review-gradle-config.
        minSdk = 36 // Android 16
        targetSdk = flutter.targetSdkVersion
        // Uses the version code from pubspec.yaml. When using split APKs, 1000 * ABI_VERSION
        // is added automatically by Flutter. (https://developer.android.com/studio/build/configure-apk-splits#configure-APK-versions)
        // You can force using the value of versionCode by specifying the `-P force-version-code-ignoring-abi=true`
        // flag during build.
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    if (releaseKeys.isFile) {
        val keys = Properties().apply { releaseKeys.inputStream().use { load(it) } }
        fun required(name: String) = keys.getProperty(name)?.takeIf { it.isNotBlank() }
            ?: throw GradleException("Missing $name in android/key.properties")

        val releaseSigning = signingConfigs.create("release") {
            val store = releaseKeys.parentFile.resolve(required("storeFile")).canonicalFile
            val alias = required("keyAlias")
            require(store.isFile) { "Release storeFile does not exist" }
            require(store.name != "debug.keystore" && !alias.equals("androiddebugkey", ignoreCase = true)) {
                "Use a dedicated release keystore and alias, not the Android debug key"
            }
            storeFile = store
            storePassword = required("storePassword")
            keyAlias = alias
            keyPassword = required("keyPassword")
        }
        buildTypes.getByName("release").signingConfig = releaseSigning
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}

dependencies {
    coreLibraryDesugaring("com.android.tools:desugar_jdk_libs:2.1.5")
}

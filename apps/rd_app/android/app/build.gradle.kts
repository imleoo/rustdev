import java.io.FileInputStream
import java.util.Properties

plugins {
    id("com.android.application")
    id("kotlin-android")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

// release 签名凭据放在 android/key.properties（已被 .gitignore 排除），不入库。
val keystoreProperties = Properties()
val keystorePropertiesFile = rootProject.file("key.properties")
if (keystorePropertiesFile.exists()) {
    keystoreProperties.load(FileInputStream(keystorePropertiesFile))
}

// 缺凭据时明确失败，不能静默退回 debug 签名。
val releaseRequested = gradle.startParameter.taskNames.any { it.contains("Release", ignoreCase = true) }
if (releaseRequested && !keystorePropertiesFile.exists()) {
    throw GradleException("release 构建需要 android/key.properties；生成步骤见 docs/Design.md §7。")
}

android {
    namespace = "dev.rustdev.rd_app"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        // flutter_local_notifications（本地通知）要求开启 core library desugaring，否则构建在依赖检查处失败
        isCoreLibraryDesugaringEnabled = true
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = JavaVersion.VERSION_17.toString()
    }

    defaultConfig {
        applicationId = "dev.rustdev.rd_app"
        minSdk = flutter.minSdkVersion
        targetSdk = flutter.targetSdkVersion
        versionCode = flutter.versionCode
        versionName = flutter.versionName
        // Rust 原生库只编了 arm64-v8a（见 rust_builder）；只让 arm64 设备安装，
        // 其他 ABI 得到明确的“不支持”提示，而不是装上后闪退。下载页须同步写明。
        ndk {
            abiFilters.add("arm64-v8a")
        }
    }

    signingConfigs {
        create("release") {
            if (keystorePropertiesFile.exists()) {
                storeFile = file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName("release")
        }
    }
}

// Flutter 的 Gradle 插件会追加自己的 abiFilters，上面的过滤因此挡不住插件自带的 armeabi-v7a / x86_64 小库：
// 包里只有这些小库、没有应用本体时，对应设备能装上但打开即崩。发布版直接把它们排除。
// debug 不排除，x86_64 模拟器仍可开发。
androidComponents {
    onVariants(selector().withBuildType("release")) { variant ->
        variant.packaging.jniLibs.excludes.addAll("**/armeabi-v7a/**", "**/x86_64/**")
    }
}

dependencies {
    implementation("androidx.core:core:1.13.1")
    coreLibraryDesugaring("com.android.tools:desugar_jdk_libs:2.1.4")
}

flutter {
    source = "../.."
}

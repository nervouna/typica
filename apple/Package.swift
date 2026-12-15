// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "Typica",
    platforms: [
        .macOS(.v14),
        .iOS(.v17),
    ],
    products: [
        .library(
            name: "TypicaCore",
            targets: ["TypicaCore"]
        ),
        .library(
            name: "TypicaEditor",
            targets: ["TypicaEditor"]
        ),
        .library(
            name: "TypicaViewers",
            targets: ["TypicaViewers"]
        ),
        .library(
            name: "TypicaUI",
            targets: ["TypicaUI"]
        ),
        .executable(
            name: "TypicaApp",
            targets: ["TypicaApp"]
        ),
    ],
    targets: [
        .binaryTarget(
            name: "TypicaFFIBinary",
            path: "Generated/TypicaFFI.xcframework"
        ),
        .target(
            name: "TypicaFFI",
            dependencies: ["TypicaFFIBinary"],
            path: "Generated/TypicaFFI",
            swiftSettings: [
                .swiftLanguageMode(.v5),
            ],
            linkerSettings: [
                .linkedLibrary("iconv"),
                .linkedLibrary("c"),
                .linkedLibrary("m"),
            ]
        ),
        .target(
            name: "TypicaCore",
            dependencies: ["TypicaFFI"]
        ),
        .target(
            name: "TypicaEditor",
            dependencies: ["TypicaCore", "TypicaFFI"]
        ),
        .target(
            name: "TypicaViewers",
            dependencies: ["TypicaCore", "TypicaFFI"]
        ),
        .target(
            name: "TypicaUI",
            dependencies: ["TypicaCore", "TypicaEditor", "TypicaViewers"]
        ),
        .executableTarget(
            name: "TypicaApp",
            dependencies: ["TypicaCore", "TypicaUI"]
        ),
        .testTarget(
            name: "TypicaTests",
            dependencies: ["TypicaCore", "TypicaEditor", "TypicaUI", "TypicaViewers"]
        ),
    ]
)

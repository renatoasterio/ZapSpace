// swift-tools-version: 6.0
import PackageDescription

// A throwaway SwiftUI window, built only to be measured (see ../README.md).
// A plain Swift package: no Xcode project is needed to build or run it.
let package = Package(
    name: "UiSwiftUI",
    platforms: [.macOS(.v14)],
    targets: [
        .executableTarget(
            name: "UiSwiftUI",
            path: "Sources/UiSwiftUI",
            swiftSettings: [.swiftLanguageMode(.v5)]
        )
    ]
)

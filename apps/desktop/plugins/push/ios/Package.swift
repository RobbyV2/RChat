// swift-tools-version:5.3

import PackageDescription

let package = Package(
  name: "tauri-plugin-rchat-push",
  platforms: [
    .iOS(.v13)
  ],
  products: [
    .library(
      name: "tauri-plugin-rchat-push",
      type: .static,
      targets: ["tauri-plugin-rchat-push"])
  ],
  dependencies: [
    .package(name: "Tauri", path: "../.tauri/tauri-api")
  ],
  targets: [
    .target(
      name: "tauri-plugin-rchat-push",
      dependencies: [
        .byName(name: "Tauri")
      ],
      path: "Sources")
  ]
)

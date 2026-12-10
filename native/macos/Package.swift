// swift-tools-version: 5.9

import PackageDescription

let package = Package(
  name: "DeepChatMac",
  platforms: [.macOS(.v12)],
  products: [
    .library(name: "DeepChatHostProtocol", targets: ["DeepChatHostProtocol"])
  ],
  targets: [
    .target(name: "DeepChatHostProtocol"),
    .testTarget(name: "DeepChatHostProtocolTests", dependencies: ["DeepChatHostProtocol"]),
  ]
)

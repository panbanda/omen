# Changelog

## [3.1.0](https://github.com/panbanda/omen/compare/omen-reporting-v3.0.0...omen-reporting-v3.1.0) (2026-12-30)


### Features

* improve analysis, add test and coverage checks, and update Rust dependencies ([#672](https://github.com/panbanda/omen/issues/672)) ([53c2ad9](https://github.com/panbanda/omen/commit/53c2ad9db4cb2626db511b99510d92d686d0ee83)), refs [#514](https://github.com/panbanda/omen/issues/514) [#523](https://github.com/panbanda/omen/issues/523) [#524](https://github.com/panbanda/omen/issues/524) [#566](https://github.com/panbanda/omen/issues/566) [#575](https://github.com/panbanda/omen/issues/575) [#641](https://github.com/panbanda/omen/issues/641) [#646](https://github.com/panbanda/omen/issues/646) [#651](https://github.com/panbanda/omen/issues/651) [#652](https://github.com/panbanda/omen/issues/652) [#653](https://github.com/panbanda/omen/issues/653) [#654](https://github.com/panbanda/omen/issues/654) [#655](https://github.com/panbanda/omen/issues/655) [#657](https://github.com/panbanda/omen/issues/657) [#658](https://github.com/panbanda/omen/issues/658) [#660](https://github.com/panbanda/omen/issues/660) [#662](https://github.com/panbanda/omen/issues/662) [#663](https://github.com/panbanda/omen/issues/663) [#665](https://github.com/panbanda/omen/issues/665) [#667](https://github.com/panbanda/omen/issues/667) [#668](https://github.com/panbanda/omen/issues/668) [#671](https://github.com/panbanda/omen/issues/671)
* **security:** follow function references in the search for paths ([#578](https://github.com/panbanda/omen/issues/578)) ([7abf138](https://github.com/panbanda/omen/commit/7abf138de665b66d6e5a075642ecbc9575c01d16))


### Bug Fixes

* **security:** bind Rails routes to actions and give the state of the guards ([#580](https://github.com/panbanda/omen/issues/580)) ([51c8022](https://github.com/panbanda/omen/commit/51c8022f71b30d60833d1e414b30e4d3bb2eedd5))
* **security:** read FastAPI dependencies as guards and give the request parameters ([#577](https://github.com/panbanda/omen/issues/577)) ([bb870be](https://github.com/panbanda/omen/commit/bb870bedf47b54fc80c35e66f02ad950fd59bb0f))

## [3.0.0](https://github.com/panbanda/omen/compare/omen-reporting-v2.0.3...omen-reporting-v3.0.0) (2026-11-16)


### ⚠ BREAKING CHANGES

* `files` and `include_projects` of `semantic_search` and `semantic_search_hyde` are arrays of strings. Before, each was one string with commas. Send `["a.rs", "b.rs"]`, not `"a.rs,b.rs"`.

### Features

* give the CLI and the MCP server one strict 5.0 interface ([#533](https://github.com/panbanda/omen/issues/533)) ([bd470b1](https://github.com/panbanda/omen/commit/bd470b137a9e6f7d761da6a8a1f312b0cfdc2cfb))
* omen 5.0 part 3: security findings, entry points, reachability ([#544](https://github.com/panbanda/omen/issues/544)) ([38f87d4](https://github.com/panbanda/omen/commit/38f87d400e35ff9ecc928b16e67182470b7abb8c))

## [2.0.3](https://github.com/panbanda/omen/compare/omen-reporting-v2.0.2...omen-reporting-v2.0.3) (2026-08-19)


### Bug Fixes

* **reporting:** require analysts to verify claims against source ([#492](https://github.com/panbanda/omen/issues/492)) ([2597c85](https://github.com/panbanda/omen/commit/2597c85b0312f0983dbcc47984731c3977155e1e)), closes [#490](https://github.com/panbanda/omen/issues/490)

## [2.0.2](https://github.com/panbanda/omen/compare/omen-reporting-v2.0.1...omen-reporting-v2.0.2) (2026-08-11)


### Bug Fixes

* **plugins:** declare the omen MCP server so it auto-configures ([#472](https://github.com/panbanda/omen/issues/472)) ([3cf9779](https://github.com/panbanda/omen/commit/3cf9779911a0d04d7d6c4bb3b8067b206d43f16b))

## [2.0.1](https://github.com/panbanda/omen/compare/omen-reporting-v2.0.0...omen-reporting-v2.0.1) (2026-01-30)


### Bug Fixes

* default --since to full history, fix plugin cohesion ([7fb09cb](https://github.com/panbanda/omen/commit/7fb09cbe54333c9c13c6ee47b6f6314258e35beb))
* default --since to full history, fix plugin cohesion issues ([406790b](https://github.com/panbanda/omen/commit/406790b15eb4536bec95109ba0cf29ef7a7a5291))

## [2.0.0](https://github.com/panbanda/omen/compare/omen-reporting-v1.0.0...omen-reporting-v2.0.0) (2026-01-28)


### ⚠ BREAKING CHANGES

* **plugins:** plugin/ renamed to plugins/development/

### Features

* **plugins:** restructure plugins and add research-backed analyst agents ([#179](https://github.com/panbanda/omen/issues/179)) ([696c000](https://github.com/panbanda/omen/commit/696c00094060f5d8034d3a0f4ac4b523b01a10b6))
* **skills:** trigger minor version bump ([#127](https://github.com/panbanda/omen/issues/127)) ([4a72df4](https://github.com/panbanda/omen/commit/4a72df486ab93770bfa27753e381a3f25ff48466))
* trigger 0.2.0 release ([525996b](https://github.com/panbanda/omen/commit/525996b8760591070a51682b65c00ec5e00ef084))
* trigger 0.2.0 release ([a24d9bf](https://github.com/panbanda/omen/commit/a24d9bfd0a7cd389cad4327da8b0f666c9b566b4))


### Bug Fixes

* final release trigger ([ed5cf8b](https://github.com/panbanda/omen/commit/ed5cf8baf4e9afc65cfe73a429ee98ee8290182c))
* final release trigger ([0e9eb61](https://github.com/panbanda/omen/commit/0e9eb618f00df0e6c00db5c31f4ff4549aa0b602))
* **mcp:** set git_path for git-requiring analyzers + fix docs ([#226](https://github.com/panbanda/omen/issues/226)) ([0dafa0e](https://github.com/panbanda/omen/commit/0dafa0ee636e11c5664a05975dec71fcc5dbfd2d))
* **release:** update release-please config for plugins directory ([#314](https://github.com/panbanda/omen/issues/314)) ([274e793](https://github.com/panbanda/omen/commit/274e793fba606a95ad4360ef5539da5b5c3dc5bc))
* retrigger release-please ([83a725c](https://github.com/panbanda/omen/commit/83a725ca2450bffae12f4a87ab42286cd864efb5))
* retrigger release-please ([3949a4f](https://github.com/panbanda/omen/commit/3949a4fa56838cc73ec48ef4b014555cbef97630))
* **satd:** filter false positives for ambiguous markers ([fb9eacc](https://github.com/panbanda/omen/commit/fb9eacce3dca4361f18111582a590235dcd7f79a))
* **satd:** filter false positives for ambiguous markers ([77eaede](https://github.com/panbanda/omen/commit/77eaedebd5f55b5be7cdd243383c9cc0c493e62e))
* trigger release ([4b99bd1](https://github.com/panbanda/omen/commit/4b99bd1f05a556b009e286a55812c12a2909e98b))

## 1.0.0 (2025-01-28)

Initial release of omen-reporting plugin with research-backed analyst agents.

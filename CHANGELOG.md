# Changelog

## [1.1.0](https://github.com/aidea-labs/stata-bridge/compare/v1.0.0...v1.1.0) (2027-01-02)


### Features

* **release:** coordinate Desktop distribution with every Core release ([4bb3dfa](https://github.com/aidea-labs/stata-bridge/commit/4bb3dfae667ada4bbfd16d1dc3f3cac6f8a106ea))
* **release:** enable Windows core distribution ([8ecfd70](https://github.com/aidea-labs/stata-bridge/commit/8ecfd70ef78a0aba5d216c394a444baa6fe54d80))
* **windows:** capture Stata graphs through private temporary files ([#35](https://github.com/aidea-labs/stata-bridge/issues/35)) ([323d587](https://github.com/aidea-labs/stata-bridge/commit/323d587c4ebb96a7e353213e1042fb4ff5318c6d))
* **windows:** discover installed Stata editions ([#32](https://github.com/aidea-labs/stata-bridge/issues/32)) ([7960a14](https://github.com/aidea-labs/stata-bridge/commit/7960a14be7b9d270cd419785046166fa2950607e))
* **windows:** enable native streaming for verified StataNow/MP ([#36](https://github.com/aidea-labs/stata-bridge/issues/36)) ([c5a760a](https://github.com/aidea-labs/stata-bridge/commit/c5a760a4d81410e9880e22e361a5e1f6a73044c7))
* **windows:** port worker IPC and process transport ([#34](https://github.com/aidea-labs/stata-bridge/issues/34)) ([a076e68](https://github.com/aidea-labs/stata-bridge/commit/a076e68cc31cfc04a75f03d51731b949fa1ccc49))
* **windows:** support Windows Stata Bridge ([dc32ca4](https://github.com/aidea-labs/stata-bridge/commit/dc32ca42c8d074c4c5e7b0955b1209e0c275ac84))
* **windows:** support Windows Stata Bridge ([#38](https://github.com/aidea-labs/stata-bridge/issues/38)) ([dc32ca4](https://github.com/aidea-labs/stata-bridge/commit/dc32ca42c8d074c4c5e7b0955b1209e0c275ac84))


### Bug Fixes

* **config:** isolate CLI and MCP configuration and history ([#37](https://github.com/aidea-labs/stata-bridge/issues/37)) ([34a6da9](https://github.com/aidea-labs/stata-bridge/commit/34a6da9650b0e6f691707f2bc1adc078c065c14b))
* **windows:** port private execution artifacts and MCP startup checks ([#33](https://github.com/aidea-labs/stata-bridge/issues/33)) ([7c867a3](https://github.com/aidea-labs/stata-bridge/commit/7c867a3ff7f742b7f7c2b99f76f9c6883e4bc72b))

## 1.0.0 (2026-12-31)


### Features

* **cli:** add --working-dir to stata-cli run ([e92c29c](https://github.com/aidea-labs/stata-bridge/commit/e92c29cab2298863fb76a5f01b111e4ed9f74a98))
* **cli:** add interactive Stata sessions with SQLite history ([4c74620](https://github.com/aidea-labs/stata-bridge/commit/4c74620fb230c7384aabfde55344487a138175d5))
* **cli:** add interactive Stata sessions with SQLite history ([be92fa3](https://github.com/aidea-labs/stata-bridge/commit/be92fa3b5e5667f5134a356fac6f9cf6b8cd51a6))
* **cli:** add offline Stata help lookup ([b756627](https://github.com/aidea-labs/stata-bridge/commit/b75662737804ddec1e8f10474fada5a38ca37602))
* **cli:** add offline Stata help lookup ([468509e](https://github.com/aidea-labs/stata-bridge/commit/468509e5e738b8707014b1c46be4c751f8d2e20b))
* **cli:** add SQLite-backed session logs ([ce77a15](https://github.com/aidea-labs/stata-bridge/commit/ce77a1568af29463b801899de60008bf186a1695))
* **cli:** finalize command entrypoint and exit codes ([f7d7ca1](https://github.com/aidea-labs/stata-bridge/commit/f7d7ca182adea0a302d2f351fa2a157723f945cb))
* **cli:** implement configuration commands ([6371619](https://github.com/aidea-labs/stata-bridge/commit/63716195eed9c7ac4193611144802db65ae021ee))
* **cli:** implement discovery commands ([1c420eb](https://github.com/aidea-labs/stata-bridge/commit/1c420ebeaf661539a33bcb9dfdd32f2b663e7481))
* **cli:** run startup and batch do-files ([39a3896](https://github.com/aidea-labs/stata-bridge/commit/39a389669910c5ac2ecca5e5ffdeab28513fe238))
* **cli:** serve Stata MCP over stdio or HTTP ([367c05e](https://github.com/aidea-labs/stata-bridge/commit/367c05ee3b0fa155cc669ea753384a6cad8f5983))
* **config:** add persistent Stata Bridge configuration ([e86faed](https://github.com/aidea-labs/stata-bridge/commit/e86faedf0c80cf0472821c3e021e6ea040959d68))
* **discovery:** add abstract discovery class ([ce0be0c](https://github.com/aidea-labs/stata-bridge/commit/ce0be0c47beb87a41c4e816538e08dbd54c8ce1d))
* **discovery:** add platform-specific installation entry path ([d6c9a93](https://github.com/aidea-labs/stata-bridge/commit/d6c9a93a4f3306c7d8f187c9a27aa13ece47ef57))
* **discovery:** add platform-specific installation entry path ([e8be325](https://github.com/aidea-labs/stata-bridge/commit/e8be3257bdd1acfb31e8fa04d17cdf757a77b9e3))
* **discovery:** impl StataDiscovery.discover_from_path for macos ([33e4ecb](https://github.com/aidea-labs/stata-bridge/commit/33e4ecbc0bc9048941f077cac33755fd5157d4d1))
* **discovery:** implement automatic Stata discovery on macOS ([3fc5ea1](https://github.com/aidea-labs/stata-bridge/commit/3fc5ea1803c84af8b67e298b26e787b25374525b))
* **discovery:** implement Linux Stata discovery ([bd2b86a](https://github.com/aidea-labs/stata-bridge/commit/bd2b86aa45dae4dc100e734cabe7924b85b4b3ca))
* **discovery:** scaffold Windows Stata discovery ([6509817](https://github.com/aidea-labs/stata-bridge/commit/650981764619c9a85c73671090079b67c402539d))
* **discovery:** support automatic Stata discovery on macOS ([9697b5d](https://github.com/aidea-labs/stata-bridge/commit/9697b5d6b8231f99b0d9787ae2ce8896a33e57b3))
* **discovery:** support loading Stata installation from environment variables ([c0edfbe](https://github.com/aidea-labs/stata-bridge/commit/c0edfbe3fb300028660a5541b5cea47ee83a25da))
* **ffi:** define Stata native function signatures and typed symbol resolution ([5ef4919](https://github.com/aidea-labs/stata-bridge/commit/5ef49195d1f1893419d0faaf68b4a12932ce6581))
* **graphics:** implement fileless native Stata graphics ([#10](https://github.com/aidea-labs/stata-bridge/issues/10)) ([30b4dc8](https://github.com/aidea-labs/stata-bridge/commit/30b4dc8164230ddfdf29ab9a5d25a0ff39fb485c))
* **graphics:** persist Stata graphs with offline export support ([4dcab3b](https://github.com/aidea-labs/stata-bridge/commit/4dcab3bab6d8c37012e6d76f5d00dbbaff2a64d9))
* **interrupt:** add Stata soft interrupts and forced worker termination ([eb9441d](https://github.com/aidea-labs/stata-bridge/commit/eb9441d7db8fa902a594ed91c0bb732cc3c6bd2b))
* **ipc:** enable concurrent worker control and task interruption ([23dd545](https://github.com/aidea-labs/stata-bridge/commit/23dd545fffc7632b081eec1ab4102489baeb0ae3))
* **ipc:** implement bidirectional Stata worker communication ([14231a5](https://github.com/aidea-labs/stata-bridge/commit/14231a560e574e2bf68f29d98af1129ba7055b69))
* **ipc:** implement JSON Lines message transport ([cbef302](https://github.com/aidea-labs/stata-bridge/commit/cbef3022116f5fe4a90357c52e077d825c1beaee))
* **ipc:** implement synchronous worker request loop ([021d331](https://github.com/aidea-labs/stata-bridge/commit/021d3319a3b8b93fb9329a0b7a5ebc638ff6d106))
* **loader:** add native Stata symbol resolution ([deb0347](https://github.com/aidea-labs/stata-bridge/commit/deb03479db1cf46ea99df2db789ac88d230ceec7))
* **loader:** implement native Stata dynamic library loading ([9049af7](https://github.com/aidea-labs/stata-bridge/commit/9049af74ff0dad37d7c85a24301208c99704928c))
* **mcp:** assign run IDs on submission and record skipped blocks ([9b9041b](https://github.com/aidea-labs/stata-bridge/commit/9b9041b7fc7e97612f539246972315cfbd113aaa))
* **mcp:** defer slow run and help calls to MCP Tasks ([161def1](https://github.com/aidea-labs/stata-bridge/commit/161def106bcd483a0c2bbf0037cd740639f2ccc5))
* **mcp:** export session commands to a Stata do-file ([aae750d](https://github.com/aidea-labs/stata-bridge/commit/aae750d3b6321015c3fcdda7b1f44459e8c73aa3))
* **mcp:** export session logs from SQLite history ([964e774](https://github.com/aidea-labs/stata-bridge/commit/964e774cb825601f84d14ec9f7485fd78a3186f0))
* **mcp:** format run content as Stata transcripts ([f95ecad](https://github.com/aidea-labs/stata-bridge/commit/f95ecad40efa72bdf90a61b22755fdf9f51360b9))
* **mcp:** implement Stata MCP server with lazy worker initialization ([97ae299](https://github.com/aidea-labs/stata-bridge/commit/97ae299cebce3fa45ccfcc5b524a1ce57ef4d050))
* **mcp:** implement the help tool ([d72740a](https://github.com/aidea-labs/stata-bridge/commit/d72740a91423f791d1b1fbc6432a1375c6120930))
* **mcp:** implement the run tool ([e4c98e3](https://github.com/aidea-labs/stata-bridge/commit/e4c98e370142bc34b693759ed480fe977adb65ee))
* **mcp:** return PNG previews from the run tool ([5050d96](https://github.com/aidea-labs/stata-bridge/commit/5050d968b84e07ca3f9697d8750e0db5fd10c68f))
* **mcp:** serve persistent Stata sessions over stdio and HTTP ([554d192](https://github.com/aidea-labs/stata-bridge/commit/554d1927319c92cfde720d7432835e5aba475493))
* **protocol:** define IPC message types and serialization ([#7](https://github.com/aidea-labs/stata-bridge/issues/7)) ([f39593a](https://github.com/aidea-labs/stata-bridge/commit/f39593a8dae5755e780bd12ab869877f820b5f22))
* **runtime:** implement native Stata runtime lifecycle and command execution ([#4](https://github.com/aidea-labs/stata-bridge/issues/4)) ([87b652c](https://github.com/aidea-labs/stata-bridge/commit/87b652c03abb4c1416c9725473f64f913c90e277))
* **session:** add Rust SDK for persistent Stata sessions ([bd94385](https://github.com/aidea-labs/stata-bridge/commit/bd9438501491db4d6320ae52731d6426d269d685))
* **session:** add Rust SDK for persistent Stata sessions ([2a10497](https://github.com/aidea-labs/stata-bridge/commit/2a104977dcbf58f6ccac1b6b6a19c965a0df2f04))
* **streaming:** support real-time Stata output ([#11](https://github.com/aidea-labs/stata-bridge/issues/11)) ([6580e46](https://github.com/aidea-labs/stata-bridge/commit/6580e46718cb06a175b7b996875cea3278c5d105))
* **worker:** automatically terminate and reap worker on drop ([20332cf](https://github.com/aidea-labs/stata-bridge/commit/20332cf8faf6fb5b3b190dfda940bf9bfb5d7cf7))
* **worker:** implement independent Stata worker process management ([#5](https://github.com/aidea-labs/stata-bridge/issues/5)) ([5056ffc](https://github.com/aidea-labs/stata-bridge/commit/5056ffc75a232a457c36dd7083451964a54e79fc))


### Bug Fixes

* **cli:** cancel the entire Stata batch on Ctrl+C ([93c9c38](https://github.com/aidea-labs/stata-bridge/commit/93c9c3819308981fa03729daf86a2c08ca3614d9))
* **cli:** recognize block headers across Stata continuations ([d4c3c7e](https://github.com/aidea-labs/stata-bridge/commit/d4c3c7e67f4ca534ba85dfcf29f95e5f485f1a13))
* **cli:** require full names for multiline Stata commands ([63e401e](https://github.com/aidea-labs/stata-bridge/commit/63e401e27e4be9b76063ab19ea6d2ef0d783d611))
* **discovery:** support executable paths on Linux ([0adde5a](https://github.com/aidea-labs/stata-bridge/commit/0adde5acc4f70c4ac3cba56081eabb95b93e4aa5))
* **mcp:** expose only implemented tools ([3b58c58](https://github.com/aidea-labs/stata-bridge/commit/3b58c5817e09821971f555960734ed1cf229744f))
* **mcp:** interrupt Stata batches on request cancellation ([e9ebd3d](https://github.com/aidea-labs/stata-bridge/commit/e9ebd3db535727eaa83ffda60743176c9c19f4a1))
* **mcp:** preserve Stata results when SQLite history writes fail ([b7145e6](https://github.com/aidea-labs/stata-bridge/commit/b7145e604ca740e4be3523d932158d2d9ea08aa8))


### Continuous Integration

* **release:** automate macOS and Linux releases ([56afd30](https://github.com/aidea-labs/stata-bridge/commit/56afd30c22c4f748ce89ef1d05016de04897916a))

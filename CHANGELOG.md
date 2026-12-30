# Changelog

## [5.2.0](https://github.com/panbanda/omen/compare/omen-v5.1.0...omen-v5.2.0) (2026-12-30)


### Features

* **diff:** give the change set in JSON and through MCP ([#576](https://github.com/panbanda/omen/issues/576)) ([39d125f](https://github.com/panbanda/omen/commit/39d125ffb6b113414c1dd9ce9b8b6ca6447dcab6))
* improve analysis, add test and coverage checks, and update Rust dependencies ([#672](https://github.com/panbanda/omen/issues/672)) ([53c2ad9](https://github.com/panbanda/omen/commit/53c2ad9db4cb2626db511b99510d92d686d0ee83)), refs [#514](https://github.com/panbanda/omen/issues/514) [#523](https://github.com/panbanda/omen/issues/523) [#524](https://github.com/panbanda/omen/issues/524) [#566](https://github.com/panbanda/omen/issues/566) [#575](https://github.com/panbanda/omen/issues/575) [#641](https://github.com/panbanda/omen/issues/641) [#646](https://github.com/panbanda/omen/issues/646) [#651](https://github.com/panbanda/omen/issues/651) [#652](https://github.com/panbanda/omen/issues/652) [#653](https://github.com/panbanda/omen/issues/653) [#654](https://github.com/panbanda/omen/issues/654) [#655](https://github.com/panbanda/omen/issues/655) [#657](https://github.com/panbanda/omen/issues/657) [#658](https://github.com/panbanda/omen/issues/658) [#660](https://github.com/panbanda/omen/issues/660) [#662](https://github.com/panbanda/omen/issues/662) [#663](https://github.com/panbanda/omen/issues/663) [#665](https://github.com/panbanda/omen/issues/665) [#667](https://github.com/panbanda/omen/issues/667) [#668](https://github.com/panbanda/omen/issues/668) [#671](https://github.com/panbanda/omen/issues/671)
* **index:** extract the methods that Ruby attribute calls define ([#618](https://github.com/panbanda/omen/issues/618)) ([5ec00b8](https://github.com/panbanda/omen/commit/5ec00b8f30e0594df2483fdd250ed6b194817b5d))
* **index:** read Vue single-file components ([#606](https://github.com/panbanda/omen/issues/606)) ([954f43c](https://github.com/panbanda/omen/commit/954f43cc94e109a0e42b5759f5c5bd1f438adef6))
* **index:** resolve Pinia stores and improve lookup and move detection performance ([#673](https://github.com/panbanda/omen/issues/673)) ([6b2dbd8](https://github.com/panbanda/omen/commit/6b2dbd88c7b279f31585e8050600b6e5ac549daf))
* **parser:** read v-bind objects, custom directives and imported dynamic components in Vue templates ([#622](https://github.com/panbanda/omen/issues/622)) ([7ce51a8](https://github.com/panbanda/omen/commit/7ce51a8f163ab26277faa0952a2b4d15d9f2a818))
* **resolve:** mark Python calls into a base class outside the repository as External ([#631](https://github.com/panbanda/omen/issues/631)) ([fd3fc2e](https://github.com/panbanda/omen/commit/fd3fc2e11765e8441f64d67a3e82a9825c843de8))
* **security:** add unsafe HTML output and correct TLS, command, code and SQL sinks ([#589](https://github.com/panbanda/omen/issues/589)) ([a675f10](https://github.com/panbanda/omen/commit/a675f1061729c52e4d614e79f50492205ebb9827))
* **security:** follow function references in the search for paths ([#578](https://github.com/panbanda/omen/issues/578)) ([7abf138](https://github.com/panbanda/omen/commit/7abf138de665b66d6e5a075642ecbc9575c01d16))
* **security:** read Go routes through repository router types, with ordered guards ([#593](https://github.com/panbanda/omen/issues/593)) ([a1c328f](https://github.com/panbanda/omen/commit/a1c328f8e147b1616c4fc31752cc3d72eefd3c4a))
* **security:** read TypeScript decorator, member and inline routes ([#590](https://github.com/panbanda/omen/issues/590)) ([8647b36](https://github.com/panbanda/omen/commit/8647b36757f67b50a8bacb4f434d26d6c9388e2e))


### Bug Fixes

* **action:** pass a JSON output over 100,000 bytes as a file ([#587](https://github.com/panbanda/omen/issues/587)) ([6135f91](https://github.com/panbanda/omen/commit/6135f91dee30d8dbb9c559e3a25de0cbbb9d3510))
* **analyzers:** correct complexity, SATD, clone, defect and change classification ([#588](https://github.com/panbanda/omen/issues/588)) ([271bb54](https://github.com/panbanda/omen/commit/271bb54be97ab7657599b87e827821ddc7cb947a))
* **analyzers:** nesting from the syntax tree, and linear complexity and dead code walks ([#595](https://github.com/panbanda/omen/issues/595)) ([4989e69](https://github.com/panbanda/omen/commit/4989e69eef5eb2167785df6d49e3707cabb6c965))
* **deps:** update url to 2.5.9 for RUSTSEC-2026-0592 ([#640](https://github.com/panbanda/omen/issues/640)) ([5c0b3cb](https://github.com/panbanda/omen/commit/5c0b3cb1e4f8f1794f988a2ebe5633fc12294ab0))
* **go:** skip comments when a declaration pairs its names and values ([#664](https://github.com/panbanda/omen/issues/664)) ([71c6c0b](https://github.com/panbanda/omen/commit/71c6c0b1c275d7b09bcf22b85b5ee46cc0c08678)), refs [#659](https://github.com/panbanda/omen/issues/659)
* **graph:** sum betweenness in a fixed order so output does not depend on threads ([#598](https://github.com/panbanda/omen/issues/598)) ([2544f39](https://github.com/panbanda/omen/commit/2544f39b02397271f49f0ef81fabb58349833ca7))
* **imports:** give a composite project the directory of its config as the root ([#617](https://github.com/panbanda/omen/issues/617)) ([21d7597](https://github.com/panbanda/omen/commit/21d75972395feaccd3dd859024d10e93c9c339e8))
* **imports:** give a Python absolute import only a top-level module ([#623](https://github.com/panbanda/omen/issues/623)) ([e8717eb](https://github.com/panbanda/omen/commit/e8717ebc0a1c55d033a1109d9ae7bf8a809aa68f))
* **index:** give a Ruby instance variable the type of all its writes ([#621](https://github.com/panbanda/omen/issues/621)) ([be12ea0](https://github.com/panbanda/omen/commit/be12ea0b7fa2aa82203b458b232c55db847dbf73))
* **index:** mark ECMAScript and test-runner globals External ([#605](https://github.com/panbanda/omen/issues/605)) ([a0a473d](https://github.com/panbanda/omen/commit/a0a473d5faca5bf9df9af2de2a98929ee510b82f))
* **index:** mark inline `type` imports in one pass ([#604](https://github.com/panbanda/omen/issues/604)) ([891725c](https://github.com/panbanda/omen/commit/891725c160fc58c371ce774fba59244c2434c51d))
* **index:** read Bash aliases and abstain on `source` through PATH ([#613](https://github.com/panbanda/omen/issues/613)) ([5a44845](https://github.com/panbanda/omen/commit/5a44845ea0d35c8dc6ced80e398ab8cb9ab19701))
* **index:** read the Rust attributes of a parent in one pass ([#644](https://github.com/panbanda/omen/issues/644)) ([0748d0f](https://github.com/panbanda/omen/commit/0748d0f2d0fc1d5557382adddb2023891e4d21bd))
* **index:** resolve Go embedded methods and package qualifiers, keep test files out of imports ([#594](https://github.com/panbanda/omen/issues/594)) ([649f216](https://github.com/panbanda/omen/commit/649f216840fc688ef22682396611e8e1f0030df7))
* **index:** resolve Ruby constant receivers lexically, and Ruby core classes as External ([#629](https://github.com/panbanda/omen/issues/629)) ([59a1c8f](https://github.com/panbanda/omen/commit/59a1c8f9f1f1e38b162cff26b5558a56d3f4e473))
* **index:** resolve Ruby constants lexically and abstain on unknown qualifiers ([#615](https://github.com/panbanda/omen/issues/615)) ([e04963d](https://github.com/panbanda/omen/commit/e04963d0e622ad646359ba6db8cee25f9a919426))
* **index:** resolve Rust calls between the crates of a workspace ([#579](https://github.com/panbanda/omen/issues/579)) ([7dbfef8](https://github.com/panbanda/omen/commit/7dbfef8ad26b6f55a5eac3176e4f8477386a788c))
* **index:** resolve TypeScript paths, workspace packages, globals, overloads and generic returns ([#591](https://github.com/panbanda/omen/issues/591)) ([04489a0](https://github.com/panbanda/omen/commit/04489a0afad961cb431f3d11c8ddfaa0a81c04ce))
* **index:** resolve wildcard re-exports with shared export tables ([#620](https://github.com/panbanda/omen/issues/620)) ([ee07ea6](https://github.com/panbanda/omen/commit/ee07ea6aac717567026d84529f792f7248c7e5fb))
* **parser:** name each C and C++ function definition for complexity ([#647](https://github.com/panbanda/omen/issues/647)) ([9bea920](https://github.com/panbanda/omen/commit/9bea9209f22093fafc78ded3197e7c8a0c130d9d))
* recognise test code, rank paged lists, and report the history window ([#581](https://github.com/panbanda/omen/issues/581)) ([fe9c544](https://github.com/panbanda/omen/commit/fe9c544afe5fce79f4aec11338367cd43ee21e4c))
* **resolve:** let only a top-level Python definition hide a builtin ([#625](https://github.com/panbanda/omen/issues/625)) ([e8c6c2b](https://github.com/panbanda/omen/commit/e8c6c2b5e145beceb8798ba0712c299ab29427de))
* **security:** bind Rails routes to actions and give the state of the guards ([#580](https://github.com/panbanda/omen/issues/580)) ([51c8022](https://github.com/panbanda/omen/commit/51c8022f71b30d60833d1e414b30e4d3bb2eedd5))
* **security:** close the Go route findings from the review of 5.1.0 ([#573](https://github.com/panbanda/omen/issues/573)) ([3dc089b](https://github.com/panbanda/omen/commit/3dc089b88d624c07c14628a65c7555fbf8a357ae))
* **security:** close the Rails route findings from the review of 5.1.0 ([#572](https://github.com/panbanda/omen/issues/572)) ([0d77c1d](https://github.com/panbanda/omen/commit/0d77c1dc73bfbd11d4cb19c453d0fd6327f92fc6))
* **security:** correct the findings of the route entry-point review ([#639](https://github.com/panbanda/omen/issues/639)) ([d6d50ed](https://github.com/panbanda/omen/commit/d6d50eda0211ef6180bd9299bf6701475e2f4463))
* **security:** find async Rust command sinks and full paths under a glob import ([#582](https://github.com/panbanda/omen/issues/582)) ([aaefd23](https://github.com/panbanda/omen/commit/aaefd23a6afcdc3d63c80cdbfbe9238ae879cd8d))
* **security:** free FastAPI and Rails route chains without recursion ([#633](https://github.com/panbanda/omen/issues/633)) ([2eb870f](https://github.com/panbanda/omen/commit/2eb870f41a2ce7fe5e7338cdb3cab9bb5a9be342))
* **security:** read FastAPI dependencies as guards and give the request parameters ([#577](https://github.com/panbanda/omen/issues/577)) ([bb870be](https://github.com/panbanda/omen/commit/bb870bedf47b54fc80c35e66f02ad950fd59bb0f))
* **security:** resolve a route handler that has a module path ([#585](https://github.com/panbanda/omen/issues/585)) ([e3112d4](https://github.com/panbanda/omen/commit/e3112d46e15c6ce609f1ba53c07a271f3004f424))
* **symbol:** refuse an ambiguous name in symbol and impact ([#584](https://github.com/panbanda/omen/issues/584)) ([104eaa9](https://github.com/panbanda/omen/commit/104eaa9356018e7989d7148a74fc1a5a64e7b328))
* walk deeply nested syntax trees without stack overflow ([#596](https://github.com/panbanda/omen/issues/596)) ([f4c6273](https://github.com/panbanda/omen/commit/f4c62731a2ddf482c35843573f2d74f24ceb7004))


### Performance Improvements

* **imports:** resolve the imports of the files in parallel ([#601](https://github.com/panbanda/omen/issues/601)) ([45440b4](https://github.com/panbanda/omen/commit/45440b4768608839f2926c9d22a82e01958c0c84))
* **imports:** sort the manifests once for each search step ([#612](https://github.com/panbanda/omen/issues/612)) ([5a3be3a](https://github.com/panbanda/omen/commit/5a3be3a3b5047271a78de851a8ef7372b8c89193))
* **index:** build package file lists once and index names by package ([#599](https://github.com/panbanda/omen/issues/599)) ([f1f2f0d](https://github.com/panbanda/omen/commit/f1f2f0d02d7bc7c1d2ad4d3ad35ff2fb38a4e0ef))
* **index:** compare the callee words of a call without copying the callee text ([#632](https://github.com/panbanda/omen/issues/632)) ([1c5cac5](https://github.com/panbanda/omen/commit/1c5cac569cab8779010fcf08d73f01b2d72012c0))
* **index:** find the nearest local name with an index of its blocks ([#614](https://github.com/panbanda/omen/issues/614)) ([8982c57](https://github.com/panbanda/omen/commit/8982c573545df39d0de914d1142eeaba782b6631))
* **index:** find the parent of each ancestor without a search from the root ([#592](https://github.com/panbanda/omen/issues/592)) ([e835f0d](https://github.com/panbanda/omen/commit/e835f0d7ec7e36db3ff0debbc22cc1c0c07c9ce0))
* **index:** keep each Bash `unalias -a` in one list ([#626](https://github.com/panbanda/omen/issues/626)) ([4b18a89](https://github.com/panbanda/omen/commit/4b18a894449007156921d8bbdd6caf6b9413219b))
* **index:** lower peak memory of Go package rules and resolver tables ([#597](https://github.com/panbanda/omen/issues/597)) ([19a0f1c](https://github.com/panbanda/omen/commit/19a0f1c22730895caa58a577ce0fa3be47e7db47))
* **index:** name Go function literals of one declaration in linear time ([#650](https://github.com/panbanda/omen/issues/650)) ([94076e6](https://github.com/panbanda/omen/commit/94076e6392305d0d95fcee2ce72b2935a03400c6))
* **index:** read the module exports one time for each module ([#586](https://github.com/panbanda/omen/issues/586)) ([d948c51](https://github.com/panbanda/omen/commit/d948c510db10eb503fe43e8e13a26d3e5ed87620))
* **index:** read the tokens of a Rust macro one time ([#648](https://github.com/panbanda/omen/issues/648)) ([847573f](https://github.com/panbanda/omen/commit/847573fe4d8b859e36b8e21231be67d315163a2c))
* **security:** find the attributes of each Rust function in one pass ([#649](https://github.com/panbanda/omen/issues/649)) ([995fedc](https://github.com/panbanda/omen/commit/995fedcbc572bd53879b7eb79ec6952595c336ae))
* **security:** find the members of each shortest path in its own part of the search ([#624](https://github.com/panbanda/omen/issues/624)) ([2bac51f](https://github.com/panbanda/omen/commit/2bac51f05a4dbccfacb4f6ac5d78c5e73d661790))
* **security:** find the sinks of the files that a symbol reaches only ([#602](https://github.com/panbanda/omen/issues/602)) ([e8c196a](https://github.com/panbanda/omen/commit/e8c196aa9ef3f55eeefd94740e9e05115583981e))
* **security:** linear Go mount chains and handler package lookups ([#610](https://github.com/panbanda/omen/issues/610)) ([6b8d393](https://github.com/panbanda/omen/commit/6b8d39311e0e16ade7a3dbf5badaa49372433c79))
* **security:** read only the sinks of the symbols that a search reaches ([#611](https://github.com/panbanda/omen/issues/611)) ([282fbe0](https://github.com/panbanda/omen/commit/282fbe0e6ea3488cb19857f1dd8106e843c55966))
* walk deep syntax trees without a parent search from the root ([#603](https://github.com/panbanda/omen/issues/603)) ([7785e16](https://github.com/panbanda/omen/commit/7785e1689eba3bb36df2803527943c9dbe35a1c0))

## [5.1.0](https://github.com/panbanda/omen/compare/omen-v5.0.0...omen-v5.1.0) (2026-11-17)


### Features

* **security:** chi, echo, gorilla/mux and gin route entry points ([#567](https://github.com/panbanda/omen/issues/567)) ([abd96c2](https://github.com/panbanda/omen/commit/abd96c2f5e07f609da7c742e25438a262f526d37))
* **security:** Rails resourceful route entry points ([#568](https://github.com/panbanda/omen/issues/568)) ([fbced40](https://github.com/panbanda/omen/commit/fbced40337e98ca316ee1ec0fb350b62c6fdb7d8))


### Bug Fixes

* **security:** close the Rails route review findings ([#570](https://github.com/panbanda/omen/issues/570)) ([f312aee](https://github.com/panbanda/omen/commit/f312aeeabfd4cb90cf108c3e8a39e5fe563308ab))

## [5.0.0](https://github.com/panbanda/omen/compare/omen-v4.30.0...omen-v5.0.0) (2026-11-16)


### ⚠ BREAKING CHANGES

Read [docs/MIGRATING-5.0.md](https://github.com/panbanda/omen/blob/main/docs/MIGRATING-5.0.md) before you upgrade. It lists each change and the action for it. The summary below is not complete.

* **CLI flags:** `--check` is now `--gate off|warn|error`. `search query -k`/`--top-k` is now `-n`/`--top`. `--days N` is now `--since Nd` on `churn`, `defect`, `hotspot` and `report generate`; `temporal` also takes `--since`. `-p` is always the repository path; `-p`, `-f`, `-c`, `-v`, `-j`, `--compact`, `--ref` and `--shallow` are global flags. `report generate --output` is now `--data`, and `mutation --output-survivors` is now `--output`. See the guide for the commands that accept `--ref`.
* **CLI output:** a gated command writes the report to stdout and the violations to stderr. `all` obeys `-f` and writes Markdown by default. `path` and `file_path` are now `file`. The analyzer `duplicates` is now `clones`, and the report files `duplicates.json` and `hotspots.json` are now `clones.json` and `hotspot.json`. `score trend` keys `Slope` and `Correlation` are lowercase. `search query --min-score` defaults to 0. `outline --file` gives repository-relative paths for files in the repository.
* **Symbol identifiers:** the form is `path#Container.name`, with `~2`, `~3` for a later duplicate. Give an identifier back as it is; do not parse it. A call with only a name as evidence is a candidate, not an edge, unless you give `--min-basis name_only`.
* **Configuration:** only TOML. The `[gate]` table is removed; each gated command has a `gate` key in its own table. Each history window is a `since` duration. A removed key is an error that names the new key; another unknown key is an error.
* **MCP:** `semantic_search` is now `search`, and `semantic_search_hyde` is removed. `files` and `include_projects` of `search` are arrays of strings. Each tool call is validated: a missing required argument, an invalid argument and an unknown argument are errors (`missing_argument`, `invalid_argument`, `unknown_argument`), not defaults. A tool failure is a result with `isError: true` and `error.code`; protocol faults stay JSON-RPC errors. Paginated tools return at most 50 items by default; read `has_more` and `next_offset`. The `days` argument is now `since`. Some defaults changed (for example `churn` history and the `clones` threshold); send the argument to keep the old value.



* remove --days; since is the one history window ([#555](https://github.com/panbanda/omen/issues/555))
* omen 5.0 part 2: analyzers on the shared index, configuration, handlers ([#543](https://github.com/panbanda/omen/issues/543))
* omen 5.0 part 1: PR comment, sink table, agent surface ([#542](https://github.com/panbanda/omen/issues/542))
* `churn` without `days` reads 180 days of history, not 30. `clones` without `similarity` uses the threshold 0.9, not 0.7. `flags` without `stale_days` uses 90 days, not the configured value or 14. Send the argument to get the old value. A configuration file now changes the results of `churn`, `clones`, `changes`, and `satd`.
* correct the review findings on the 5.0 interface ([#535](https://github.com/panbanda/omen/issues/535))
* `files` and `include_projects` of `semantic_search` and `semantic_search_hyde` are arrays of strings. Before, each was one string with commas. Send `["a.rs", "b.rs"]`, not `"a.rs,b.rs"`.

### Features

* **cohesion:** measure classes from the shared index ([#548](https://github.com/panbanda/omen/issues/548)) ([1bb8d2d](https://github.com/panbanda/omen/commit/1bb8d2d1a0f328454f3ee227517a6255329ad96b))
* give the CLI and the MCP server one strict 5.0 interface ([#533](https://github.com/panbanda/omen/issues/533)) ([bd470b1](https://github.com/panbanda/omen/commit/bd470b137a9e6f7d761da6a8a1f312b0cfdc2cfb))
* **index:** classify standard-library, builtin and dependency calls as External ([#550](https://github.com/panbanda/omen/issues/550)) ([3624771](https://github.com/panbanda/omen/commit/3624771f6d523510f7448641c16201e30dc29f4f))
* omen 5.0 part 1: PR comment, sink table, agent surface ([#542](https://github.com/panbanda/omen/issues/542)) ([8945463](https://github.com/panbanda/omen/commit/8945463bf2a0d5cac208902a9f5f09f21c6d096a))
* omen 5.0 part 2: analyzers on the shared index, configuration, handlers ([#543](https://github.com/panbanda/omen/issues/543)) ([7451ea8](https://github.com/panbanda/omen/commit/7451ea8bd36fee16c5c66d0f9bd937a13ab20785))
* omen 5.0 part 3: security findings, entry points, reachability ([#544](https://github.com/panbanda/omen/issues/544)) ([38f87d4](https://github.com/panbanda/omen/commit/38f87d400e35ff9ecc928b16e67182470b7abb8c))
* remove --days; since is the one history window ([#555](https://github.com/panbanda/omen/issues/555)) ([7a03a0a](https://github.com/panbanda/omen/commit/7a03a0acc8830ec734a988714f407f436a89fd84))


### Bug Fixes

* correct the review findings on the 5.0 interface ([#535](https://github.com/panbanda/omen/issues/535)) ([00d5807](https://github.com/panbanda/omen/commit/00d580771ae558b5b423e4eb27a9b5333f8ba6b5))
* **deps:** update quinn-udp to 0.5.16 for RUSTSEC-2026-0538 ([#534](https://github.com/panbanda/omen/issues/534)) ([07d830d](https://github.com/panbanda/omen/commit/07d830d425829241fe91a38ff2b187b7d8d3ff9e))
* **deps:** update rusqlite to 0.42 for RUSTSEC-2026-0459 ([#532](https://github.com/panbanda/omen/issues/532)) ([9b84d36](https://github.com/panbanda/omen/commit/9b84d364639edd7df8d8f9d2bd72b93bf00c7759))
* **deps:** update rustls, quinn-proto, pulldown-cmark, webpki for security advisories ([#526](https://github.com/panbanda/omen/issues/526)) ([f72749f](https://github.com/panbanda/omen/commit/f72749f60f390426b208486704f76fba8b665db1))
* make the MCP server and the CLI give the same result ([#536](https://github.com/panbanda/omen/issues/536)) ([a9fb5e4](https://github.com/panbanda/omen/commit/a9fb5e40fccb07be35fca41aad914faf321ae7e5))
* **mutation:** a process group exists until its last process is reaped ([#539](https://github.com/panbanda/omen/issues/539)) ([a5721a3](https://github.com/panbanda/omen/commit/a5721a3e5755b5af36649856877a7a6fc740b06a))
* **mutation:** give an interrupted run one exit status ([#538](https://github.com/panbanda/omen/issues/538)) ([864a002](https://github.com/panbanda/omen/commit/864a0025f2e92bee11b7b75c68ce63798079475a))
* post-merge review of cohesion and External calls ([#552](https://github.com/panbanda/omen/issues/552)) ([94e3b1d](https://github.com/panbanda/omen/commit/94e3b1d1601b1f860126f57976f7189fd3f0dce9))
* post-merge review of mutation safety, ledger, and report generate ([#553](https://github.com/panbanda/omen/issues/553)) ([de7b351](https://github.com/panbanda/omen/commit/de7b351ff0e79590375dd1958637836e0e43172c))
* **search:** keep two definitions with one name in one file ([#540](https://github.com/panbanda/omen/issues/540)) ([95f26e1](https://github.com/panbanda/omen/commit/95f26e1dcdd4e66e01ceb78adb4a9d2f4533d85a))
* ternary complexity, ledger inheritance, in-place mutation writes ([#549](https://github.com/panbanda/omen/issues/549)) ([6a65487](https://github.com/panbanda/omen/commit/6a65487144f908eb24bb3ee78963b8a41f758122))


### Performance Improvements

* **index:** look up top-level names and C# locals by key ([#561](https://github.com/panbanda/omen/issues/561)) ([cf4e66d](https://github.com/panbanda/omen/commit/cf4e66dcc2e1b1ef7098967cf4692950b1f8a323))
* **index:** read parents from the walk and class bodies once ([#558](https://github.com/panbanda/omen/issues/558)) ([9a7a7b0](https://github.com/panbanda/omen/commit/9a7a7b0cf093d3b08c50c9b4b8b344b17e254e3a))
* **index:** share keys, compact call evidence, and parse one file at a time ([#546](https://github.com/panbanda/omen/issues/546)) ([3696791](https://github.com/panbanda/omen/commit/36967916d2f1f06a888bc6cadc282b8c51ecdae6))

## [4.30.0](https://github.com/panbanda/omen/compare/omen-v4.29.0...omen-v4.30.0) (2026-09-18)


### Features

* **benchmark:** port the paired quality benchmark to Rust ([#515](https://github.com/panbanda/omen/issues/515)) ([78f1b19](https://github.com/panbanda/omen/commit/78f1b196309b709541f22231cd8ba4e9294cc670))


### Bug Fixes

* **deps:** update rust crate tree-sitter to 0.27 ([#503](https://github.com/panbanda/omen/issues/503)) ([966c7eb](https://github.com/panbanda/omen/commit/966c7ebb045293f0ae28698700f6fb73842d6268))

## [4.29.0](https://github.com/panbanda/omen/compare/omen-v4.28.3...omen-v4.29.0) (2026-09-15)


### Features

* **analysis:** expose call evidence and reproducible quality gates ([#506](https://github.com/panbanda/omen/issues/506)) ([aa8aafe](https://github.com/panbanda/omen/commit/aa8aafecc45d1a579238a10bafca9301957980ed))
* **mcp:** compact context losslessly and disambiguate definitions ([#508](https://github.com/panbanda/omen/issues/508)) ([0652ad8](https://github.com/panbanda/omen/commit/0652ad87d68b0fca7c68875e6963958af88fc383))

## [4.28.3](https://github.com/panbanda/omen/compare/omen-v4.28.2...omen-v4.28.3) (2026-09-02)


### Bug Fixes

* anchor churn windows at the analyzed revision ([#496](https://github.com/panbanda/omen/issues/496)) ([#501](https://github.com/panbanda/omen/issues/501)) ([5e96350](https://github.com/panbanda/omen/commit/5e9635069e9f04dfa9f1439eee0f313114362c64))
* **deps:** update rust crate gix to 0.87 ([#498](https://github.com/panbanda/omen/issues/498)) ([8a1147c](https://github.com/panbanda/omen/commit/8a1147ca4ee54795b5c52e4efdd60f725a472141))
* name JS/TS arrow functions from their binding context ([#495](https://github.com/panbanda/omen/issues/495)) ([#500](https://github.com/panbanda/omen/issues/500)) ([352fbeb](https://github.com/panbanda/omen/commit/352fbebce70f918fd760c26273a0ab14a2dbee99))

## [4.28.2](https://github.com/panbanda/omen/compare/omen-v4.28.1...omen-v4.28.2) (2026-08-19)


### Bug Fixes

* **reporting:** require analysts to verify claims against source ([#492](https://github.com/panbanda/omen/issues/492)) ([2597c85](https://github.com/panbanda/omen/commit/2597c85b0312f0983dbcc47984731c3977155e1e)), closes [#490](https://github.com/panbanda/omen/issues/490)
* **score:** sample trend across actual commit range, not epoch-to-now ([#489](https://github.com/panbanda/omen/issues/489)) ([6cdf6c7](https://github.com/panbanda/omen/commit/6cdf6c7f1387a69b056e0ae7084b1631a6231f3e))

## [4.28.1](https://github.com/panbanda/omen/compare/omen-v4.28.0...omen-v4.28.1) (2026-08-12)


### Bug Fixes

* correct per-function complexity for nested functions ([#481](https://github.com/panbanda/omen/issues/481)) ([8796fb5](https://github.com/panbanda/omen/commit/8796fb596926001d04dfc6b3c1e8cf55c26d30ce))

## [4.28.0](https://github.com/panbanda/omen/compare/omen-v4.27.0...omen-v4.28.0) (2026-08-11)


### Features

* **clones:** exclude test code from the duplication metric by default ([#477](https://github.com/panbanda/omen/issues/477)) ([f619bae](https://github.com/panbanda/omen/commit/f619baeba22b2db83412cb3239ee872c32a2e764))

## [4.27.0](https://github.com/panbanda/omen/compare/omen-v4.26.1...omen-v4.27.0) (2026-08-11)


### Features

* add stubs analyzer for incomplete-implementation detection ([#474](https://github.com/panbanda/omen/issues/474)) ([7f291a2](https://github.com/panbanda/omen/commit/7f291a2e2da4ede2b8fba56e0f12492a4845e9cf))
* **report:** add Back/Forward navigation buttons ([#471](https://github.com/panbanda/omen/issues/471)) ([c91c443](https://github.com/panbanda/omen/commit/c91c443b5475008e3fa74bc677a01af6f57a8ce6))


### Bug Fixes

* **plugins:** declare the omen MCP server so it auto-configures ([#472](https://github.com/panbanda/omen/issues/472)) ([3cf9779](https://github.com/panbanda/omen/commit/3cf9779911a0d04d7d6c4bb3b8067b206d43f16b))

## [4.26.1](https://github.com/panbanda/omen/compare/omen-v4.26.0...omen-v4.26.1) (2026-08-11)


### Bug Fixes

* **action:** make the PR comment actionable, drop noise ([#466](https://github.com/panbanda/omen/issues/466)) ([ddeaba0](https://github.com/panbanda/omen/commit/ddeaba0a16b6c7c074fc89f31b710e63570227f7))

## [4.26.0](https://github.com/panbanda/omen/compare/omen-v4.25.0...omen-v4.26.0) (2026-08-11)


### Features

* overhaul agent-facing CLI and MCP DX ([#460](https://github.com/panbanda/omen/issues/460)) ([a527afe](https://github.com/panbanda/omen/commit/a527afec2bce6fe4ca3a8729cdd33ca1287bb5cf))


### Bug Fixes

* address code-review findings on the merged security/perf work ([#465](https://github.com/panbanda/omen/issues/465)) ([8aae3d0](https://github.com/panbanda/omen/commit/8aae3d0e9b063345958ab6e8e04c39b03d56a7f0))
* correctness bugs across analyzers (closes [#452](https://github.com/panbanda/omen/issues/452), [#453](https://github.com/panbanda/omen/issues/453), [#454](https://github.com/panbanda/omen/issues/454)) ([#458](https://github.com/panbanda/omen/issues/458)) ([389e379](https://github.com/panbanda/omen/commit/389e379e3f8f38aaba4264fce18f4011d375aa92))
* **deps:** update rust crate gix to 0.86 ([#449](https://github.com/panbanda/omen/issues/449)) ([eddf3b4](https://github.com/panbanda/omen/commit/eddf3b4c34b7b07791515ff8bb5b4c71a1368c19))
* **deps:** update rust crate rusqlite to 0.40 ([#450](https://github.com/panbanda/omen/issues/450)) ([531953d](https://github.com/panbanda/omen/commit/531953d0387b20fec0210d9d6899cf067af0271b))
* **report:** stored XSS via repo-derived data in HTML reports ([#457](https://github.com/panbanda/omen/issues/457)) ([d2f6dc7](https://github.com/panbanda/omen/commit/d2f6dc7ce825de22a84c31075cfacc1f494b178b))


### Performance Improvements

* eliminate redundant analyzer runs in 'omen all' and score ([#461](https://github.com/panbanda/omen/issues/461)) ([5c7d626](https://github.com/panbanda/omen/commit/5c7d62639eeeedd4edc69345874e222514683a95))
* optimize analyzer hot loops, algorithms, and memory ([#462](https://github.com/panbanda/omen/issues/462)) ([9987320](https://github.com/panbanda/omen/commit/9987320c78193f95991a303c39b8cf91c0b8f847))

## [4.25.0](https://github.com/panbanda/omen/compare/omen-v4.24.2...omen-v4.25.0) (2026-06-11)


### Features

* add --compact and --top/--offset flags for token-efficient agent output ([#419](https://github.com/panbanda/omen/issues/419)) ([a1cd73d](https://github.com/panbanda/omen/commit/a1cd73dde4f78a2451e0f15e1b4257173d305890))
* add agent-ready analysis outputs ([#418](https://github.com/panbanda/omen/issues/418)) ([f842988](https://github.com/panbanda/omen/commit/f842988378911f773f8e6c39d04eb9119676c20a))


### Bug Fixes

* harden graphify audit findings ([#414](https://github.com/panbanda/omen/issues/414)) ([4529430](https://github.com/panbanda/omen/commit/45294304daa91c0bd5125527cc49896cf05129b5))

## [4.24.2](https://github.com/panbanda/omen/compare/omen-v4.24.1...omen-v4.24.2) (2026-04-30)


### Bug Fixes

* adapt to tree-sitter 0.26 and tree-sitter-go 0.25 API changes ([a16ec84](https://github.com/panbanda/omen/commit/a16ec845e800fd2a419285bca11c7f0286e2d40b))
* **deps:** update tree-sitter packages ([3f54ca2](https://github.com/panbanda/omen/commit/3f54ca25788e974eeb848b8ad0fcb495b1e1e7d0))
* **docker:** use distroless/cc base for glibc binary ([ff0e2d8](https://github.com/panbanda/omen/commit/ff0e2d8e7eb3f528e23c38b6abc2001f985b341a))
* **docker:** use distroless/cc base so glibc binary can start ([336546d](https://github.com/panbanda/omen/commit/336546d0e5df55eb34e4abe256c3db153c11f106))

## [4.24.1](https://github.com/panbanda/omen/compare/omen-v4.24.0...omen-v4.24.1) (2026-04-29)


### Bug Fixes

* **ci:** use source repo for brew deploy ([d383a58](https://github.com/panbanda/omen/commit/d383a5800d62f8127206fe4980cb413c2d644516))
* **mutation:** correct Rust return-value default replacement ([578af03](https://github.com/panbanda/omen/commit/578af032d68296da2003c66317ea2513848d9b53))
* **mutation:** correct Rust return-value default replacement ([1bec48e](https://github.com/panbanda/omen/commit/1bec48e6849c661a8c8d89cf01d5197900df6288))


### Performance Improvements

* **duplicates:** drop redundant join+split in fragment normalization ([33016b2](https://github.com/panbanda/omen/commit/33016b20f24a5abdfb239b90bce31d09ebf11ef9))
* **duplicates:** drop redundant join+split in fragment normalization ([6f6fce8](https://github.com/panbanda/omen/commit/6f6fce87151523bac01ac7f790a6293700ae8189))

## [4.24.0](https://github.com/panbanda/omen/compare/omen-v4.23.0...omen-v4.24.0) (2026-02-10)


### Features

* **config:** replace toml with figment for layered config ([600e8f9](https://github.com/panbanda/omen/commit/600e8f98e80a9eeb7df3a75e9aae582b61b784eb))
* **config:** replace toml with figment for layered config ([4a3cfe6](https://github.com/panbanda/omen/commit/4a3cfe6c5af8be66d49361d55593937984f7dca2))

## [4.23.0](https://github.com/panbanda/omen/compare/omen-v4.22.0...omen-v4.23.0) (2026-02-08)


### Features

* AST-aware chunking for semantic search ([#386](https://github.com/panbanda/omen/issues/386)) ([82d3833](https://github.com/panbanda/omen/commit/82d38338219d2611ac43705ba0f0c9a2ea1c137f))
* **semantic:** add complexity metrics to search ([#387](https://github.com/panbanda/omen/issues/387)) ([af59b18](https://github.com/panbanda/omen/commit/af59b186c5b5b2208d293ae8cab0bd98a4aac15f))
* **semantic:** add multi-repo cross-project search ([#388](https://github.com/panbanda/omen/issues/388)) ([bacfe50](https://github.com/panbanda/omen/commit/bacfe50d16663bf4c5532aca53209afcb2f4f052))

## [4.22.0](https://github.com/panbanda/omen/compare/omen-v4.21.2...omen-v4.22.0) (2026-02-07)


### Features

* replace neural embeddings with TF-IDF semantic search ([7162f76](https://github.com/panbanda/omen/commit/7162f7678eea69a6962a51a87ccdd8195335d9a3))
* replace neural embeddings with TF-IDF semantic search ([90e9514](https://github.com/panbanda/omen/commit/90e95145706e386a4f4267c3cdcb7d5a9c521052))


### Bug Fixes

* address CodeRabbit review feedback ([90407d8](https://github.com/panbanda/omen/commit/90407d8cd0b2ad1c1eeb9a1b10f4d415c3c559dd))
* remove floating major version tag and use full release tags ([a5f8429](https://github.com/panbanda/omen/commit/a5f8429f3426096a5c7fcb76f32d61692039f78f))
* remove floating major version tag and use full release tags ([9ef964d](https://github.com/panbanda/omen/commit/9ef964dfd30be13d022c78242e1a80b2304933b3))

## [4.21.2](https://github.com/panbanda/omen/compare/omen-v4.21.1...omen-v4.21.2) (2026-02-05)


### Bug Fixes

* checkout release tag before creating major version tag ([397f561](https://github.com/panbanda/omen/commit/397f561bf649647d046228acf91a01ab4b3e9833))
* checkout release tag before creating major version tag ([82e2200](https://github.com/panbanda/omen/commit/82e220042705f12a8efd32fdb87b36b084eae039))

## [4.21.1](https://github.com/panbanda/omen/compare/omen-v4.21.0...omen-v4.21.1) (2026-02-05)


### Bug Fixes

* address code review feedback on error handling ([9916923](https://github.com/panbanda/omen/commit/99169237daa06ae6aadcb7b0478f27668a54d2f1))
* guard against null comment body when searching for existing comment ([7e2cd5f](https://github.com/panbanda/omen/commit/7e2cd5f3485e3df8eaf6699e535a3190e3388a9e))
* improve label removal and add configurable colors ([4357bb6](https://github.com/panbanda/omen/commit/4357bb66428c416b252a6ab8c818c3c61300f460))

## [4.21.0](https://github.com/panbanda/omen/compare/omen-v4.20.3...omen-v4.21.0) (2026-02-05)


### Features

* add --target flag to omen diff command ([c475177](https://github.com/panbanda/omen/commit/c475177b4a918f920b178688631ccba98af3fe2b))
* add collapsible AI agent tips section to PR comment ([3153140](https://github.com/panbanda/omen/commit/3153140ffe92fe1d4673d533e036d16ba87cbe97))
* add GitHub Action for PR diff risk and health scoring ([6b7440e](https://github.com/panbanda/omen/commit/6b7440e258330950f6310c244cab28eace9b2ed0))
* add GitHub Action for PR diff risk and health scoring ([e9f8e50](https://github.com/panbanda/omen/commit/e9f8e5031460d85a611873d178ed0f52000fc965))


### Bug Fixes

* address CodeRabbit review feedback ([a514909](https://github.com/panbanda/omen/commit/a5149091344d127c5ff3af9c65a8d90fef6de505))
* emit candidate call edges for cross-file function-as-value refs ([bbfd1f2](https://github.com/panbanda/omen/commit/bbfd1f28757bd1eae8d505029702e39184688415))
* reduce dead code false positives for callbacks and generated files ([e474580](https://github.com/panbanda/omen/commit/e474580d2408323074e8a8b8eceab29c028e2777))
* reduce dead code false positives for callbacks and generated files ([0a1b2d8](https://github.com/panbanda/omen/commit/0a1b2d8ef3dc8dd1394ed0cbae5efb22f334c4de))
* resolve file paths for oversized JSON in comment step ([eadbf94](https://github.com/panbanda/omen/commit/eadbf94fb42d8796a267663c557e2c3da4690692))
* skip generated files at reporting, not collection ([ad9bccf](https://github.com/panbanda/omen/commit/ad9bccfe2fa60bce5f8b94b0885f1a1a415d49c4))
* use std::path::Path for portable filename extraction ([2f70fed](https://github.com/panbanda/omen/commit/2f70fed8c416910b0637d3a1bf63911b61356076))

## [4.20.3](https://github.com/panbanda/omen/compare/omen-v4.20.2...omen-v4.20.3) (2026-01-31)


### Bug Fixes

* add missing MCP tool handlers and fix notification handling ([77c5097](https://github.com/panbanda/omen/commit/77c5097137daaaec057f8b87b6a94c69d86ac126))
* correct parser language handling for all 13 supported languages ([f5b0f68](https://github.com/panbanda/omen/commit/f5b0f68c32b135a7c77dce5720af1aca49129057))
* improve analyzer correctness for hotspot, repomap, cohesion, and deadcode ([#362](https://github.com/panbanda/omen/issues/362)) ([cf99fb5](https://github.com/panbanda/omen/commit/cf99fb5a18bd63efec89a4bc408c2a21b51aaffa))
* improve mutation operator correctness and coverage ([1997870](https://github.com/panbanda/omen/commit/1997870cae8ab1ed11cbdde334756148caba253b))
* improve mutation testing safety and reliability ([27b6c8a](https://github.com/panbanda/omen/commit/27b6c8af11463538cd0436b080ade7312f07f5ab))
* prevent git argument injection in remote and blame ([ea1e810](https://github.com/panbanda/omen/commit/ea1e81036dc740b7694dd1f6b4ecd565e55cd4bd))
* prevent git argument injection in remote and blame operations ([388d6f6](https://github.com/panbanda/omen/commit/388d6f63e6fb379de683b97f1c91f86290aa1dc5))
* prevent panics on multi-byte UTF-8 string truncation ([#358](https://github.com/panbanda/omen/issues/358)) ([abfdaa8](https://github.com/panbanda/omen/commit/abfdaa8ccc566e3844f7ea0e854cf6ef6480ee15))
* remove unsafe transmute of tree_sitter::Node in parser ([521c54d](https://github.com/panbanda/omen/commit/521c54d22dded58def78be330e3b79317dc3825a))
* replace panicking unwraps with proper error handling ([09743f9](https://github.com/panbanda/omen/commit/09743f9cfe267b846c14da8904b3e5a8e320f9ab))


### Performance Improvements

* eliminate quadratic hotpaths in analyzers ([b8f8bb3](https://github.com/panbanda/omen/commit/b8f8bb3510381003d7c61ad33468a29016f16c5b))

## [4.20.2](https://github.com/panbanda/omen/compare/omen-v4.20.1...omen-v4.20.2) (2026-01-31)


### Bug Fixes

* address review feedback on report optimization ([2055b5b](https://github.com/panbanda/omen/commit/2055b5b8cda295f6218258e1ad56b913bbff9a47))
* **graph:** detect Rust imports and module dependencies ([6706dc5](https://github.com/panbanda/omen/commit/6706dc558094aebf45e963bbffe7224e5b6539be))
* **graph:** detect Rust imports and module dependencies ([6edd8b4](https://github.com/panbanda/omen/commit/6edd8b42a939d10244ffe64576e138b459c7d6fd))


### Performance Improvements

* reduce HTML report size and improve load performance ([40d13cf](https://github.com/panbanda/omen/commit/40d13cf053e928090ab727941a8c1cf7bcae5cc9))
* reduce HTML report size by replacing table rows with JSON data ([7325f17](https://github.com/panbanda/omen/commit/7325f17a3d9d7e04bea49542c5b35c21173bbb12))

## [4.20.1](https://github.com/panbanda/omen/compare/omen-v4.20.0...omen-v4.20.1) (2026-01-31)


### Performance Improvements

* 8x faster diff analyzer via path-filtered git log ([08e6514](https://github.com/panbanda/omen/commit/08e6514ff8bf2efd3ebb40f784b5aa6ed0cd5493))
* use path-filtered git log in build_churn_for_files ([597b453](https://github.com/panbanda/omen/commit/597b45387ef685e556d720fde25fe0e059f0d399))

## [4.20.0](https://github.com/panbanda/omen/compare/omen-v4.19.0...omen-v4.20.0) (2026-01-31)


### Features

* enrich changes/diff risk scoring with file-level signals ([37d5a3d](https://github.com/panbanda/omen/commit/37d5a3df3ecbc1e3a7f7ca8d12d8cbb64f503933))
* file-level risk signals for changes/diff analyzers ([9c3a721](https://github.com/panbanda/omen/commit/9c3a721cabf6492eb8ef0a77d7e9008a69d0b364))


### Bug Fixes

* address review feedback for file-level risk signals ([a58239a](https://github.com/panbanda/omen/commit/a58239af581b9c9d2d26fe94d267f0346615a22e))
* populate diff churn context and real line counts ([82ad978](https://github.com/panbanda/omen/commit/82ad978b907a5ef24df7d8c0f2b6d70a9e3759a5))

## [4.19.0](https://github.com/panbanda/omen/compare/omen-v4.18.1...omen-v4.19.0) (2026-01-30)


### Features

* default report to 1y, add --samples for trend resolution ([70eab85](https://github.com/panbanda/omen/commit/70eab85ea4491964031dc78f8ca205e3524e3ea5))
* default report to 1y, add --samples for trend resolution ([0f58bf4](https://github.com/panbanda/omen/commit/0f58bf40529c577899da620b2d9e8348e693346b))

## [4.18.1](https://github.com/panbanda/omen/compare/omen-v4.18.0...omen-v4.18.1) (2026-01-30)


### Bug Fixes

* complexity score granularity and report annotation display ([28aa81c](https://github.com/panbanda/omen/commit/28aa81cfedec7e09b26cb120e170877652c0e647))
* complexity score granularity, report annotation display ([9b427d4](https://github.com/panbanda/omen/commit/9b427d468572c1a9eca5ecbfe88963dac015e603))

## [4.18.0](https://github.com/panbanda/omen/compare/omen-v4.17.1...omen-v4.18.0) (2026-01-30)


### Features

* add exclude_built_assets config to filter minified/bundled files ([98407d4](https://github.com/panbanda/omen/commit/98407d4c6ec7c475e4eba843bd454bedfb7851d6))
* add exclude_built_assets config to filter minified/bundled files ([b08d3f7](https://github.com/panbanda/omen/commit/b08d3f78f3c339fb58c06c2cd9206fa4b87ea230))


### Bug Fixes

* consolidate env-var tests to eliminate race condition ([39c8b9d](https://github.com/panbanda/omen/commit/39c8b9df2c476375e936719a4df96f46cff8a768))
* make "m" parse as months in --since flag ([30e0693](https://github.com/panbanda/omen/commit/30e0693fce90085ddac08529ecd54474169d5439))
* make "m" parse as months, not minutes, in --since flag ([89c5201](https://github.com/panbanda/omen/commit/89c52011044f9ba160fae5e538a348398a3dce9a))

## [4.17.1](https://github.com/panbanda/omen/compare/omen-v4.17.0...omen-v4.17.1) (2026-01-30)


### Bug Fixes

* churn empty when --since all, add file path to cohesion table ([5e62ec1](https://github.com/panbanda/omen/commit/5e62ec111b199a6303f0f67db4f097ec52feba3f))
* churn empty when --since all, add file path to cohesion table ([fc3ef5b](https://github.com/panbanda/omen/commit/fc3ef5bbc98f4fcdfb7c7b641e17785cb365f0fc))

## [4.17.0](https://github.com/panbanda/omen/compare/omen-v4.16.0...omen-v4.17.0) (2026-01-30)


### Features

* **report:** improve HTML report UX and fix analyzer accuracy ([2ae8052](https://github.com/panbanda/omen/commit/2ae80522c3dca18ffb9e4b33da47930ee7c254e3))
* **report:** improve HTML report UX and fix analyzer accuracy ([009e99c](https://github.com/panbanda/omen/commit/009e99c336b405e80717e6c00efd875733ef7faf))


### Bug Fixes

* default --since to full history, fix plugin cohesion ([7fb09cb](https://github.com/panbanda/omen/commit/7fb09cbe54333c9c13c6ee47b6f6314258e35beb))
* default --since to full history, fix plugin cohesion issues ([406790b](https://github.com/panbanda/omen/commit/406790b15eb4536bec95109ba0cf29ef7a7a5291))

## [4.16.0](https://github.com/panbanda/omen/compare/omen-v4.15.0...omen-v4.16.0) (2026-01-30)


### Features

* **report:** add temporal coupling, arch smells, dependency graph, and TDG sections ([8fd3e9c](https://github.com/panbanda/omen/commit/8fd3e9c773f773e89da8bb6af065fca996ecf86b))
* **report:** add temporal coupling, arch smells, dependency graph, and TDG sections ([ac8b670](https://github.com/panbanda/omen/commit/ac8b6701317ce0b5dd1a34498cda74a9614ea95c))
* **report:** improve language filter, notable events, and trend display ([a4b4775](https://github.com/panbanda/omen/commit/a4b4775401d2ae5ca0ea68defb69b4a4ccac770c))
* **report:** improve language filter, notable events, and trend display ([11db034](https://github.com/panbanda/omen/commit/11db034ca336033353f1a3a1dab2af631044fb7e))
* **report:** migrate Chart.js to Apache ECharts + fix ownership deserialization ([#335](https://github.com/panbanda/omen/issues/335)) ([0fb84c9](https://github.com/panbanda/omen/commit/0fb84c923b154a0bcf2ab0b35c58dd4e2bbabca3))

## [4.15.0](https://github.com/panbanda/omen/compare/omen-v4.14.1...omen-v4.15.0) (2026-01-29)


### Features

* **graph:** add Ruby dependency extraction and resolution ([2625020](https://github.com/panbanda/omen/commit/262502037d91aaab7efba632e9447421701acaf9))
* **graph:** resolve Ruby CamelCase constants to snake_case filenames ([018bde8](https://github.com/panbanda/omen/commit/018bde88fe4abc7d91634711e756c0efa584be2e))
* **parser:** add comprehensive Ruby dependency extraction ([8490d0c](https://github.com/panbanda/omen/commit/8490d0cfc12216bf44b779ed53ef68103526e6d4))
* **report:** add language filter pills to HTML report tables ([317f407](https://github.com/panbanda/omen/commit/317f40785daae89a1b552125af8bc24b3294cdd8))
* **report:** add language filter pills to report tables ([0e2e5e7](https://github.com/panbanda/omen/commit/0e2e5e7322eac36eb191cb44175b47c469754fb3))


### Bug Fixes

* **score:** improve accuracy of complexity, smells, and coupling scores ([6bdd61a](https://github.com/panbanda/omen/commit/6bdd61ab8367d86260316e5a577cefdefd951916))
* **score:** improve accuracy of complexity, smells, coupling, and flag priority ([78a1fe7](https://github.com/panbanda/omen/commit/78a1fe7c0c5b27adf70407ef5ed64e4311efbeec))

## [4.14.1](https://github.com/panbanda/omen/compare/omen-v4.14.0...omen-v4.14.1) (2026-01-29)


### Bug Fixes

* **tdg:** add serde default for penalties_applied field ([9eb1151](https://github.com/panbanda/omen/commit/9eb11515505634a28255514291dd5beb029ded33))


### Performance Improvements

* **blame:** use git CLI blame instead of gix pure-Rust blame ([3485694](https://github.com/panbanda/omen/commit/3485694831a81852872aa8f412f39f9f688e0756))
* **flags:** replace per-file gix log with bulk git CLI call ([f4671fb](https://github.com/panbanda/omen/commit/f4671fb35a36b9a0ddf364fa7ee93abb1b120b46))
* optimize report generation for large repos ([fc0d0da](https://github.com/panbanda/omen/commit/fc0d0da6e6e26f037c8809ef9c0d547f89a32e01))
* **report:** parallelize analyzers and compute score from disk ([4bfe688](https://github.com/panbanda/omen/commit/4bfe6881a90b81fe0626397c0622dee7fa45e82f))

## [4.14.0](https://github.com/panbanda/omen/compare/omen-v4.13.1...omen-v4.14.0) (2026-01-29)


### Features

* multi-language critical defect detection via AST ([db735ad](https://github.com/panbanda/omen/commit/db735adbf7d7ebdadc5060eee2880a55b1057b27))
* **trend:** include notable commit messages in trend data points ([0b425ef](https://github.com/panbanda/omen/commit/0b425ef71aa349cfc99b663fc5b9d97e45ee5f75))


### Bug Fixes

* AST-based TDG defect detection, fix glob exclude matching ([74077a9](https://github.com/panbanda/omen/commit/74077a93546ffe1fc664ee6f67a1ff945c2c50c3))
* relative paths in FileSet and add trend commit context ([11d234a](https://github.com/panbanda/omen/commit/11d234a2838753fdb4e91ed67b17e0c3b63b585f))
* store relative paths in FileSet for consistent path handling ([926f103](https://github.com/panbanda/omen/commit/926f103c5160f5d6a356e4080379f7d28f410984))
* use AST for TDG critical defect detection, fix glob exclude matching ([feb1190](https://github.com/panbanda/omen/commit/feb1190923b274fad778e3625a034550fbff5b49))

## [4.13.1](https://github.com/panbanda/omen/compare/omen-v4.13.0...omen-v4.13.1) (2026-01-29)


### Bug Fixes

* audit-driven analyzer fixes, parallelization, and test coverage ([79cdc5c](https://github.com/panbanda/omen/commit/79cdc5c2b3d856392730ea2fe2d8222d8ca3c61d))
* audit-driven analyzer fixes, parallelization, and test coverage ([50a2b7c](https://github.com/panbanda/omen/commit/50a2b7c084f29f8c49f325d9880b75f8d87ea94a))
* resolve clippy warnings from pre-commit lint ([462dd0b](https://github.com/panbanda/omen/commit/462dd0b003b50fd9ea14e0562b66375fa4ff654a))

## [4.13.0](https://github.com/panbanda/omen/compare/omen-v4.12.0...omen-v4.13.0) (2026-01-28)


### Features

* **score:** add CI quality gate with clippy::unwrap_used enforcement ([#316](https://github.com/panbanda/omen/issues/316)) ([dfb635f](https://github.com/panbanda/omen/commit/dfb635f7efd650e72395bf4cd9deffd95e586f17))


### Bug Fixes

* **release:** update release-please config for plugins directory ([#314](https://github.com/panbanda/omen/issues/314)) ([274e793](https://github.com/panbanda/omen/commit/274e793fba606a95ad4360ef5539da5b5c3dc5bc))

## [4.12.0](https://github.com/panbanda/omen/compare/omen-v4.11.0...omen-v4.12.0) (2026-01-28)


### Features

* **deadcode:** use cargo check for Rust dead code detection ([#311](https://github.com/panbanda/omen/issues/311)) ([fad30d0](https://github.com/panbanda/omen/commit/fad30d0649abe50d60b237299f968a0611105f79))


### Bug Fixes

* **analyzers:** use content_source for historical commit analysis ([#313](https://github.com/panbanda/omen/issues/313)) ([a915573](https://github.com/panbanda/omen/commit/a915573f335bc04bc913fdac02b26903ac8dcc8a))

## [4.11.0](https://github.com/panbanda/omen/compare/omen-v4.10.2...omen-v4.11.0) (2026-01-26)


### Features

* **mutation:** add comprehensive mutation testing with 21 operators ([4ed000d](https://github.com/panbanda/omen/commit/4ed000d3323bfd09092d53e4e5c9d48aace8c7a2))
* **mutation:** add ML-based survivability predictor ([f5b7f42](https://github.com/panbanda/omen/commit/f5b7f42cd1977b2ed4cd58732a2f308eb479ea2c))
* **mutation:** add model persistence and training command ([490f6ce](https://github.com/panbanda/omen/commit/490f6ce494f49891b939667d513ce825db08f0ea))
* **mutation:** implement --skip-predicted for ML-based mutant filtering ([369c147](https://github.com/panbanda/omen/commit/369c1471ba28502a46325d0fe72a530078195c29))


### Bug Fixes

* **mutation:** apply glob and exclude filters from CLI args ([631af4d](https://github.com/panbanda/omen/commit/631af4d82c97630e5e5b45b89621130b1238f761))

## [4.10.2](https://github.com/panbanda/omen/compare/omen-v4.10.1...omen-v4.10.2) (2026-01-24)


### Bug Fixes

* **security:** resolve code scanning alerts [#58](https://github.com/panbanda/omen/issues/58) and [#37](https://github.com/panbanda/omen/issues/37) ([066c7e5](https://github.com/panbanda/omen/commit/066c7e52ba2879c49ec3cfed24a6f52d88edc1e9))
* **security:** resolve code scanning alerts [#58](https://github.com/panbanda/omen/issues/58) and [#37](https://github.com/panbanda/omen/issues/37) ([45cc725](https://github.com/panbanda/omen/commit/45cc72529874366329c1dd4133cbbfb1f244ca98))

## [4.10.1](https://github.com/panbanda/omen/compare/omen-v4.10.0...omen-v4.10.1) (2026-01-24)


### Bug Fixes

* **cohesion:** detect Ruby class references for CBO metric ([aa82728](https://github.com/panbanda/omen/commit/aa82728b5ff1b2846e8d9eadbbc2df866c787061))
* **cohesion:** detect Ruby class references for CBO metric ([36643e3](https://github.com/panbanda/omen/commit/36643e32989e7f46c8b469e16522952c04988819))
* **complexity:** add catch_clause to flat types for cognitive complexity ([#303](https://github.com/panbanda/omen/issues/303)) ([4907e9a](https://github.com/panbanda/omen/commit/4907e9af0f1a0829878e9bb98a1031e269fa0a36))


### Performance Improvements

* optimize graph, repomap, defect, and smells analyzers ([#305](https://github.com/panbanda/omen/issues/305)) ([81cc571](https://github.com/panbanda/omen/commit/81cc571a6be421f54a2452fe08dbc9f73bb8b0e3))

## [4.10.0](https://github.com/panbanda/omen/compare/omen-v4.9.4...omen-v4.10.0) (2026-01-23)


### Features

* **satd:** add documentation debt category per SATD taxonomy ([f02100e](https://github.com/panbanda/omen/commit/f02100e690fe890bdbea3cc64405d7a3323be685))
* **tdg:** integrate hotspot and temporal coupling analyzers ([688ec39](https://github.com/panbanda/omen/commit/688ec3993c0c6319621c7d14486e0d07551b99c7))


### Bug Fixes

* **cohesion:** correct LCOM labeling and adjust WMC threshold ([#294](https://github.com/panbanda/omen/issues/294)) ([351ea2b](https://github.com/panbanda/omen/commit/351ea2b06b5e45eeba2bc29320084013e71df19f))
* **complexity:** correct cognitive complexity algorithm per SonarSource spec ([2df8eec](https://github.com/panbanda/omen/commit/2df8eecf8e10c34ec7addfe237b294f3b22ccf9d))
* **deadcode:** use qualified names to prevent function name collisions ([#295](https://github.com/panbanda/omen/issues/295)) ([882672f](https://github.com/panbanda/omen/commit/882672f6669000ce5c18fe13381602916c374161))
* **defect:** document integration gaps and improve complexity estimation ([2ca702d](https://github.com/panbanda/omen/commit/2ca702de0b94f33bc547249fc059fa95a9f555a3))
* **repomap:** use deterministic ordering for call resolution ([#298](https://github.com/panbanda/omen/issues/298)) ([aae782a](https://github.com/panbanda/omen/commit/aae782a9f7e9e03e7157a9d9402f569f7f142a90))
* **tdg:** correct stub factors and critical defect detection ([e309e43](https://github.com/panbanda/omen/commit/e309e43c234335721de795b647acd4979f81ad37))

## [4.9.4](https://github.com/panbanda/omen/compare/omen-v4.9.3...omen-v4.9.4) (2026-01-13)


### Performance Improvements

* **trend:** use git tree objects for historical analysis ([b7ade2e](https://github.com/panbanda/omen/commit/b7ade2e08c0ceaaee26bf35ed0ec6bedc1c4dfb5))
* **trend:** use git tree objects for historical analysis ([263a6a6](https://github.com/panbanda/omen/commit/263a6a64bc214329c46468b397693d8695fe6121))

## [4.9.3](https://github.com/panbanda/omen/compare/omen-v4.9.2...omen-v4.9.3) (2026-01-13)


### Performance Improvements

* **ownership:** parallelize blame operations - 11.5x faster ([4bd0962](https://github.com/panbanda/omen/commit/4bd096268361f9c93dad2f2fe204a7593d176fd5))
* **ownership:** parallelize blame operations and use filtered file set ([eb45d97](https://github.com/panbanda/omen/commit/eb45d9749913d0cf56a2bcbdd8df981c326d6bb0))

## [4.9.2](https://github.com/panbanda/omen/compare/omen-v4.9.1...omen-v4.9.2) (2026-01-13)


### Bug Fixes

* **satd:** filter false positives for ambiguous markers ([fb9eacc](https://github.com/panbanda/omen/commit/fb9eacce3dca4361f18111582a590235dcd7f79a))
* **satd:** filter false positives for ambiguous markers ([77eaede](https://github.com/panbanda/omen/commit/77eaedebd5f55b5be7cdd243383c9cc0c493e62e))

## [4.9.1](https://github.com/panbanda/omen/compare/omen-v4.9.0...omen-v4.9.1) (2026-01-13)


### Bug Fixes

* **lint:** collapse nested if and remove default() on unit struct ([25bf265](https://github.com/panbanda/omen/commit/25bf26507acc0faa95b1a678be6f16d38eebc298))
* **report:** show feature flag age/priority/files in HTML report ([e051491](https://github.com/panbanda/omen/commit/e0514918b987acae8092e90fd446ac18d98f092a))
* **report:** show feature flags + perf(parser,deadcode): eliminate lock contention ([107605d](https://github.com/panbanda/omen/commit/107605dad49c36007486925fb164cf9a2ac19ae8))


### Performance Improvements

* **analyzers:** optimize complexity, satd, and graph analyzers ([b6b3f2c](https://github.com/panbanda/omen/commit/b6b3f2cf6bfd969b1421412474504018f7e63412))
* **parser,deadcode:** eliminate lock contention and reduce allocations ([e2d2101](https://github.com/panbanda/omen/commit/e2d2101a0feb1f0345fc6836d6aa095708ba0d34))

## [4.9.0](https://github.com/panbanda/omen/compare/omen-v4.8.0...omen-v4.9.0) (2026-01-11)


### Features

* **git:** implement git blame using gix ([dfda93f](https://github.com/panbanda/omen/commit/dfda93fd6663e054190c2a8eea9b40711cc1c68a))
* **git:** implement git blame using gix ([6e3d578](https://github.com/panbanda/omen/commit/6e3d57807096df857b0d466ca895ab8ba45e181c))
* **score:** add TDG, coupling, smells analyzers and programmatic summary ([9d9725e](https://github.com/panbanda/omen/commit/9d9725e2b5dad2b3ede3daf57394092ba6ac44e1))


### Bug Fixes

* **flags:** fix CLI --provider option and expand Flipper patterns ([9c1c2b0](https://github.com/panbanda/omen/commit/9c1c2b0850e4db1475509e330084b01578ba3728))
* **report:** achieve parity between 4.x and 3.x HTML reports ([bc2c392](https://github.com/panbanda/omen/commit/bc2c392424987b71daba73d390f7c6f3ffbf4cd7))
* **report:** remove generic programmatic summary generation ([a736abf](https://github.com/panbanda/omen/commit/a736abfd860eeb1c6691815b0df27663b0cebda1))


### Performance Improvements

* **flags:** pre-compile queries and cache git log results ([45bfb9c](https://github.com/panbanda/omen/commit/45bfb9c527c4d226cdc4a7c436f42018d2cad59e))
* **flags:** pre-compile queries and cache git log results ([70fd3e5](https://github.com/panbanda/omen/commit/70fd3e5d65a61490b4659786498a2df627f22545))
* reduce allocations and optimize hot paths ([26f7cfe](https://github.com/panbanda/omen/commit/26f7cfe0d3e9ce28f3b75225855b2fbfb0b0c2e5))
* reduce allocations and optimize hot paths ([788f4bc](https://github.com/panbanda/omen/commit/788f4bc83a6bf4cfee548414a49f9bc5c0e1f801))

## [4.8.0](https://github.com/panbanda/omen/compare/omen-v4.7.1...omen-v4.8.0) (2026-01-10)


### Features

* **score:** add missing components and implement trend analysis ([#273](https://github.com/panbanda/omen/issues/273)) ([08227a6](https://github.com/panbanda/omen/commit/08227a61ead1d5b795bd98e091f7879f0d2ce668))

## [4.7.1](https://github.com/panbanda/omen/compare/omen-v4.7.0...omen-v4.7.1) (2026-01-10)


### Bug Fixes

* **deps:** update rust crate colored to v3 ([#268](https://github.com/panbanda/omen/issues/268)) ([cb44701](https://github.com/panbanda/omen/commit/cb44701fca66c04bbbed7d09f884a0d116473bea))
* **deps:** update rust crate tokenizers to 0.22 ([#266](https://github.com/panbanda/omen/issues/266)) ([6a3d54a](https://github.com/panbanda/omen/commit/6a3d54ab9f9374e54bb0cdc0bc747649382e89fb))

## [4.7.0](https://github.com/panbanda/omen/compare/omen-v4.6.0...omen-v4.7.0) (2026-01-10)


### Features

* **complexity:** add --check mode for threshold enforcement ([#262](https://github.com/panbanda/omen/issues/262)) ([3b76aad](https://github.com/panbanda/omen/commit/3b76aad53c513a9f8b8494f9956abcba4dd17ccf))

## [4.6.0](https://github.com/panbanda/omen/compare/omen-v4.5.1...omen-v4.6.0) (2026-01-09)


### Features

* **flags:** implement custom_providers support with tree-sitter queries ([#260](https://github.com/panbanda/omen/issues/260)) ([1076012](https://github.com/panbanda/omen/commit/107601243d8ed08e3f9cf0cba7cc284f04d0dcf7))

## [4.5.1](https://github.com/panbanda/omen/compare/omen-v4.5.0...omen-v4.5.1) (2026-01-09)


### Bug Fixes

* **hotspot:** use log_with_stats to collect file changes from git history ([#256](https://github.com/panbanda/omen/issues/256)) ([3f658a4](https://github.com/panbanda/omen/commit/3f658a416c3d99942d6ebc01ed9ae65df17ceb4f))
* **temporal:** use log_with_stats and correct date format for git history ([#258](https://github.com/panbanda/omen/issues/258)) ([52bb82b](https://github.com/panbanda/omen/commit/52bb82b17d9dca3e783a65e176b1920c77b0860b))

## [4.5.0](https://github.com/panbanda/omen/compare/omen-v4.4.0...omen-v4.5.0) (2026-01-09)


### Features

* add progress bars for long-running operations ([#253](https://github.com/panbanda/omen/issues/253)) ([1d1566d](https://github.com/panbanda/omen/commit/1d1566dfa38cd2b5cf1bac477c97f95bd850df46))


### Bug Fixes

* **deps:** update rust crate rusqlite to 0.38 ([#251](https://github.com/panbanda/omen/issues/251)) ([0b8fbc0](https://github.com/panbanda/omen/commit/0b8fbc06e4181b4ed7133258b43145a3da2d932f))

## [4.4.0](https://github.com/panbanda/omen/compare/omen-v4.3.1...omen-v4.4.0) (2026-01-09)


### Features

* **semantic:** replace ONNX with candle for embeddings ([#243](https://github.com/panbanda/omen/issues/243)) ([84d2b50](https://github.com/panbanda/omen/commit/84d2b504b78324051d0f63a587c4d496af395f80))


### Performance Improvements

* **semantic:** parallel file parsing and batch embeddings ([#245](https://github.com/panbanda/omen/issues/245)) ([02b051c](https://github.com/panbanda/omen/commit/02b051c96d9e4795f37d2f09b061363f7cee2970))

## [4.3.1](https://github.com/panbanda/omen/compare/omen-v4.3.0...omen-v4.3.1) (2026-01-08)


### Bug Fixes

* **deps:** update rust crate indicatif to 0.18 ([#233](https://github.com/panbanda/omen/issues/233)) ([f9306a1](https://github.com/panbanda/omen/commit/f9306a1fe6bb7f35065a566f5951efb72c7ffb70))
* **deps:** update rust crate jsonrpsee to 0.26 ([#234](https://github.com/panbanda/omen/issues/234)) ([27183a9](https://github.com/panbanda/omen/commit/27183a90bf1a64243d7b9980ff46404b141c6a91))
* **deps:** update rust crate petgraph to 0.8 ([#235](https://github.com/panbanda/omen/issues/235)) ([150c86f](https://github.com/panbanda/omen/commit/150c86f47360b91052b07106aefabe269b44c88d))
* **deps:** update rust crate pulldown-cmark to 0.13 ([#238](https://github.com/panbanda/omen/issues/238)) ([075baad](https://github.com/panbanda/omen/commit/075baad26135bf345aad2ec9288356f1c5109ec1))
* **deps:** update rust crate toml to 0.9 ([#240](https://github.com/panbanda/omen/issues/240)) ([af099a9](https://github.com/panbanda/omen/commit/af099a9df7d9f7f464b15f944ba896e8a36749bf))


### Performance Improvements

* **git:** replace CLI git calls with native gix library ([#241](https://github.com/panbanda/omen/issues/241)) ([73378ae](https://github.com/panbanda/omen/commit/73378ae2b74564c8e44d9e5ae61e66ba0f0a30c6))

## [4.3.0](https://github.com/panbanda/omen/compare/omen-v4.2.0...omen-v4.3.0) (2026-01-08)


### Features

* **remote:** implement remote repository scanning with report improvements ([#230](https://github.com/panbanda/omen/issues/230)) ([4f1a945](https://github.com/panbanda/omen/commit/4f1a945eb73748236776fca57a4954f7f8aadcac))

## [4.2.0](https://github.com/panbanda/omen/compare/omen-v4.1.0...omen-v4.2.0) (2026-01-07)


### Features

* **remote:** implement remote repository scanning for CLI ([#228](https://github.com/panbanda/omen/issues/228)) ([4a48633](https://github.com/panbanda/omen/commit/4a486330f04c3cbaa13d8ef3615b83e1869517e6))


### Bug Fixes

* **mcp:** set git_path for git-requiring analyzers + fix docs ([#226](https://github.com/panbanda/omen/issues/226)) ([0dafa0e](https://github.com/panbanda/omen/commit/0dafa0ee636e11c5664a05975dec71fcc5dbfd2d))

## [4.1.0](https://github.com/panbanda/omen/compare/omen-v4.0.5...omen-v4.1.0) (2026-01-06)


### Features

* **report:** add HTML report rendering matching Go 3.x version ([#224](https://github.com/panbanda/omen/issues/224)) ([3af50da](https://github.com/panbanda/omen/commit/3af50da6abb6a100bb40ce5440cd90aa38c4f6bc))

## [4.0.5](https://github.com/panbanda/omen/compare/omen-v4.0.4...omen-v4.0.5) (2026-01-06)


### Bug Fixes

* update MCP manifest comment to reflect registry status ([1c200e7](https://github.com/panbanda/omen/commit/1c200e74891eecf7b64408c0cb7a312b8625fbe6))

## [4.0.4](https://github.com/panbanda/omen/compare/omen-v4.0.3...omen-v4.0.4) (2026-01-06)


### Bug Fixes

* **mcp:** add schema and fix name format for MCP registry ([78b741a](https://github.com/panbanda/omen/commit/78b741a6b20df52373780db2d48db684a6080e88))

## [4.0.3](https://github.com/panbanda/omen/compare/omen-v4.0.2...omen-v4.0.3) (2026-01-06)


### Bug Fixes

* **ci:** use shasum for cross-platform checksum generation ([de77430](https://github.com/panbanda/omen/commit/de77430bec2e03bc736746ce833fb277d23633d0))

## [4.0.2](https://github.com/panbanda/omen/compare/omen-v4.0.1...omen-v4.0.2) (2026-01-06)


### Bug Fixes

* **ci:** explicitly add cross-compilation target with rustup ([5fb3efd](https://github.com/panbanda/omen/commit/5fb3efdc226b4ca41734f15271ff8806606f12fe))

## [4.0.1](https://github.com/panbanda/omen/compare/omen-v4.0.0...omen-v4.0.1) (2026-01-06)


### Bug Fixes

* **ci:** replace retired macos-13 runner with macos-14 ([#214](https://github.com/panbanda/omen/issues/214)) ([7086f4f](https://github.com/panbanda/omen/commit/7086f4fb069d8973fed806a88420f8c49a859aec))

## [4.0.0](https://github.com/panbanda/omen/compare/omen-v3.3.0...omen-v4.0.0) (2026-01-06)


### ⚠ BREAKING CHANGES

* This release removes the Go implementation entirely and replaces it with a pure Rust implementation.

### Features

* complete Rust rewrite of Omen CLI ([#204](https://github.com/panbanda/omen/issues/204)) ([7d26fe2](https://github.com/panbanda/omen/commit/7d26fe2a2ec198fa4306165e3fdc9ec31fa866b4))
* efficiency optimizations, AST abstraction, and LLM prompt improvements ([#202](https://github.com/panbanda/omen/issues/202)) ([c8cabb4](https://github.com/panbanda/omen/commit/c8cabb4ed3e1d7a0433b46037610ff0322487a9a))
* **parser:** add Inspector interface with comprehensive tests ([#203](https://github.com/panbanda/omen/issues/203)) ([78e4075](https://github.com/panbanda/omen/commit/78e4075a77aad530d98e4baf6b7ec479978c7459))


### Bug Fixes

* added rust logo ([#206](https://github.com/panbanda/omen/issues/206)) ([51c98e7](https://github.com/panbanda/omen/commit/51c98e746cba12148f8515e17264ef68d8bf3dc0))
* **ci:** add Docker builds and reset release manifest ([#207](https://github.com/panbanda/omen/issues/207)) ([6986e62](https://github.com/panbanda/omen/commit/6986e621bf56aca9f90408928fce1eb8a093c4fc))
* rename crate to omen-cli and reset version for release-please ([#208](https://github.com/panbanda/omen/issues/208)) ([cd68273](https://github.com/panbanda/omen/commit/cd68273e84cfd8ed41a56ccd0cac5240f1c8069b))
* **renovate:** replace invalid preset with :separateMajorReleases ([#211](https://github.com/panbanda/omen/issues/211)) ([18bd757](https://github.com/panbanda/omen/commit/18bd757c8e5a98fa07492f9f3d8a4130dddce896))

## [3.3.0](https://github.com/panbanda/omen/compare/omen-v3.2.0...omen-v3.3.0) (2026-01-03)


### Features

* **context:** add callers/callees to focused context for LLM code navigation ([#195](https://github.com/panbanda/omen/issues/195)) ([c1d4578](https://github.com/panbanda/omen/commit/c1d45788309a472f4b75c590b52ac74360230507))
* **context:** add diff context for PR review ([#199](https://github.com/panbanda/omen/issues/199)) ([31f3704](https://github.com/panbanda/omen/commit/31f3704948226dfe37b6ce51cc15df5865c458a0))
* **context:** add related test files to focused context ([#200](https://github.com/panbanda/omen/issues/200)) ([08514d9](https://github.com/panbanda/omen/commit/08514d9f4fc7c0da340a2c3535d01a31168a7198))
* **repomap:** add function signatures with types ([#196](https://github.com/panbanda/omen/issues/196)) ([34521ad](https://github.com/panbanda/omen/commit/34521ad9d79b2888da2180476394cde5599fe95a))

## [3.2.0](https://github.com/panbanda/omen/compare/omen-v3.1.0...omen-v3.2.0) (2025-12-26)


### Features

* implement result caching for complexity analysis ([#190](https://github.com/panbanda/omen/issues/190)) ([8c009d9](https://github.com/panbanda/omen/commit/8c009d9f3ecee33eab7c09de69fec4771aad5070))


### Bug Fixes

* **hotspot:** apply exclude patterns to hotspot analysis ([#189](https://github.com/panbanda/omen/issues/189)) ([98a0437](https://github.com/panbanda/omen/commit/98a0437e563e7a8864e63bc11ca36d41a970ac83))

## [3.1.0](https://github.com/panbanda/omen/compare/omen-v3.0.0...omen-v3.1.0) (2025-12-16)


### Features

* **report:** add component annotations to trend chart ([#182](https://github.com/panbanda/omen/issues/182)) ([313d325](https://github.com/panbanda/omen/commit/313d3257f6ca5ebb3360f299d3f9b7aafbaa56ee))


### Bug Fixes

* apply exclude patterns to git-based analyzers ([#183](https://github.com/panbanda/omen/issues/183)) ([d782f11](https://github.com/panbanda/omen/commit/d782f11485dd6ad6e8ff5d8d32c2bc4b0b31599f))

## [3.0.0](https://github.com/panbanda/omen/compare/omen-v2.8.0...omen-v3.0.0) (2025-12-16)


### ⚠ BREAKING CHANGES

* **plugins:** plugin/ renamed to plugins/development/

### Features

* **plugins:** restructure plugins and add research-backed analyst agents ([#179](https://github.com/panbanda/omen/issues/179)) ([696c000](https://github.com/panbanda/omen/commit/696c00094060f5d8034d3a0f4ac4b523b01a10b6))


### Bug Fixes

* **report:** use analysis.Service for all analyzers in report generate ([#180](https://github.com/panbanda/omen/issues/180)) ([8e41471](https://github.com/panbanda/omen/commit/8e41471453012f044de7f67e656ad5c665144620))

## [2.8.0](https://github.com/panbanda/omen/compare/omen-v2.7.0...omen-v2.8.0) (2025-12-15)


### Features

* **report:** enhance HTML report with datatables, markdown, and generate-report command ([#176](https://github.com/panbanda/omen/issues/176)) ([76c4dd8](https://github.com/panbanda/omen/commit/76c4dd89a3c71dba782afb1f7182dc1da3aeac78))

## [2.7.0](https://github.com/panbanda/omen/compare/omen-v2.6.3...omen-v2.7.0) (2025-12-15)


### Features

* **report:** add HTML health report generation ([#172](https://github.com/panbanda/omen/issues/172)) ([52b1a88](https://github.com/panbanda/omen/commit/52b1a8856c8bf1003f6c0d49201b345667904b68))


### Bug Fixes

* **release:** separate marketplace.json into own release-please package ([#173](https://github.com/panbanda/omen/issues/173)) ([75d5a54](https://github.com/panbanda/omen/commit/75d5a54d165ae4d8a004f4667b0c25f1bae60697))

## [2.6.3](https://github.com/panbanda/omen/compare/omen-v2.6.2...omen-v2.6.3) (2025-12-14)


### Performance Improvements

* **mcp:** reduce tool description context size by 43% ([#167](https://github.com/panbanda/omen/issues/167)) ([f96272e](https://github.com/panbanda/omen/commit/f96272e3e68813b2546a359d46847e800f27f135))

## [2.6.2](https://github.com/panbanda/omen/compare/omen-v2.6.1...omen-v2.6.2) (2025-12-10)


### Performance Improvements

* **churn:** use native git for 20x faster history analysis ([#164](https://github.com/panbanda/omen/issues/164)) ([109086f](https://github.com/panbanda/omen/commit/109086f1f846a75664ec858d30f9c0416c063870))

## [2.6.1](https://github.com/panbanda/omen/compare/omen-v2.6.0...omen-v2.6.1) (2025-12-10)


### Bug Fixes

* **featureflags:** correct tree-sitter query predicate association ([#162](https://github.com/panbanda/omen/issues/162)) ([8989ac6](https://github.com/panbanda/omen/commit/8989ac6990f2bd45213911d8576a23a2292dd017))

## [2.6.0](https://github.com/panbanda/omen/compare/omen-v2.5.0...omen-v2.6.0) (2025-12-10)


### Features

* **health-report:** add feature flags and convert skill to command ([#160](https://github.com/panbanda/omen/issues/160)) ([247e49b](https://github.com/panbanda/omen/commit/247e49ba08664077f2332955701ec02dccc6b75f))

## [2.5.0](https://github.com/panbanda/omen/compare/omen-v2.4.3...omen-v2.5.0) (2025-12-10)


### Features

* **skills:** add health-report skill and MCP prompt ([#158](https://github.com/panbanda/omen/issues/158)) ([740e8de](https://github.com/panbanda/omen/commit/740e8de9b0723634ce7537adce0963676b05d5f4))

## [2.4.3](https://github.com/panbanda/omen/compare/omen-v2.4.2...omen-v2.4.3) (2025-12-09)


### Bug Fixes

* **churn:** rename TotalCommits to TotalFileChanges for clarity ([#156](https://github.com/panbanda/omen/issues/156)) ([3454d55](https://github.com/panbanda/omen/commit/3454d555a1a7865ffa278e07f161d706c2ba73d1))

## [2.4.2](https://github.com/panbanda/omen/compare/omen-v2.4.1...omen-v2.4.2) (2025-12-09)


### Bug Fixes

* **score:** apply default exclusions to trend analysis ([#153](https://github.com/panbanda/omen/issues/153)) ([06433da](https://github.com/panbanda/omen/commit/06433da2915437ceb5079c1632decfb89f441d85))

## [2.4.1](https://github.com/panbanda/omen/compare/omen-v2.4.0...omen-v2.4.1) (2025-12-09)


### Bug Fixes

* **vcs:** sort commits by date in FindCommitsAtIntervals ([#151](https://github.com/panbanda/omen/issues/151)) ([0cb7178](https://github.com/panbanda/omen/commit/0cb7178e9d0468487df5020773cec59e378299bd))

## [2.4.0](https://github.com/panbanda/omen/compare/omen-v2.3.0...omen-v2.4.0) (2025-12-09)


### Features

* **scanner:** always exclude .omen directory regardless of config ([#148](https://github.com/panbanda/omen/issues/148)) ([ef15501](https://github.com/panbanda/omen/commit/ef1550169798ab824be7cb1bf2acd08fe87a396a))

## [2.3.0](https://github.com/panbanda/omen/compare/omen-v2.2.0...omen-v2.3.0) (2025-12-09)


### Features

* **context:** add focused context for file and symbol analysis ([#146](https://github.com/panbanda/omen/issues/146)) ([d457e20](https://github.com/panbanda/omen/commit/d457e20b6640c7e21864cf63a72dfcfb9c1ef765))

## [2.2.0](https://github.com/panbanda/omen/compare/omen-v2.1.0...omen-v2.2.0) (2025-12-09)


### Features

* **context:** add focused context for file and symbol analysis ([#144](https://github.com/panbanda/omen/issues/144)) ([828788d](https://github.com/panbanda/omen/commit/828788d6f511e2581c5496f91dad8b62fc1b66a4))

## [2.1.0](https://github.com/panbanda/omen/compare/omen-v2.0.0...omen-v2.1.0) (2025-12-09)


### Features

* **analyzer:** improve detection accuracy and add context window mode ([#139](https://github.com/panbanda/omen/issues/139)) ([dfb03d5](https://github.com/panbanda/omen/commit/dfb03d5adb7bd9b8ef7186ecd6528021025f881f))

## [2.0.0](https://github.com/panbanda/omen/compare/omen-v1.6.0...omen-v2.0.0) (2025-12-09)


### ⚠ BREAKING CHANGES

* **cli:** Internal CLI framework changed from urfave/cli to spf13/cobra. External CLI interface remains compatible.
* Analyze methods now require ContentSource parameter

### Features

* **cli:** migrate from urfave/cli to spf13/cobra ([#137](https://github.com/panbanda/omen/issues/137)) ([a8ab119](https://github.com/panbanda/omen/commit/a8ab1190f192a7fd4193ac6afb6b412fb0da3ce1))
* **deadcode:** improve React/JSX detection and semantic extraction ([#142](https://github.com/panbanda/omen/issues/142)) ([0b5a595](https://github.com/panbanda/omen/commit/0b5a5958e3571bc6afb79f8e38f68a0036ca31ee))
* git-tree trend analysis, skills marketplace ([#135](https://github.com/panbanda/omen/issues/135)) ([8d457ff](https://github.com/panbanda/omen/commit/8d457ff13ad41999cead3b6f7c314cc24e2496c3))
* **remote:** add remote repository scanning ([#138](https://github.com/panbanda/omen/issues/138)) ([5170ec9](https://github.com/panbanda/omen/commit/5170ec9d4d4d633d7467e20f4d88bc3e9a107d00))

## [1.6.0](https://github.com/panbanda/omen/compare/omen-v1.5.0...omen-v1.6.0) (2025-12-07)


### Features

* **score:** add composite repository score analyzer ([#130](https://github.com/panbanda/omen/issues/130)) ([a98df4c](https://github.com/panbanda/omen/commit/a98df4c4b9da2344306897416aa55bbc67bea48e))
* **score:** add historical trend analysis ([#132](https://github.com/panbanda/omen/issues/132)) ([b73eed8](https://github.com/panbanda/omen/commit/b73eed8b183e0d12eb6204029b2128a61f3e0c8d))

## [1.5.0](https://github.com/panbanda/omen/compare/omen-v1.4.7...omen-v1.5.0) (2025-12-02)


### Features

* **skills:** trigger minor version bump ([#127](https://github.com/panbanda/omen/issues/127)) ([4a72df4](https://github.com/panbanda/omen/commit/4a72df486ab93770bfa27753e381a3f25ff48466))

## [1.4.7](https://github.com/panbanda/omen/compare/omen-v1.4.6...omen-v1.4.7) (2025-12-02)


### Bug Fixes

* **plugin:** use correct source field name in marketplace config ([#123](https://github.com/panbanda/omen/issues/123)) ([a0850ba](https://github.com/panbanda/omen/commit/a0850ba81bb7bd550182e40275803a121107e747))
* **plugin:** use remote git URL for marketplace source ([#121](https://github.com/panbanda/omen/issues/121)) ([8362306](https://github.com/panbanda/omen/commit/836230628df633b41d76dcd23daa42ad1db8d2af))

## [1.4.6](https://github.com/panbanda/omen/compare/omen-v1.4.5...omen-v1.4.6) (2025-12-02)


### Bug Fixes

* **release:** strip omen-v prefix from binary version ([682ef32](https://github.com/panbanda/omen/commit/682ef321b8f54c77aae3e40fb9ad2ab7425a557b))

## [1.4.5](https://github.com/panbanda/omen/compare/omen-v1.4.4...omen-v1.4.5) (2025-12-02)


### Bug Fixes

* **mcp:** correct manifest schema compliance for OCI packages ([9543b10](https://github.com/panbanda/omen/commit/9543b10042d358a7eaa9162885c9c1de240feb0b))

## [1.4.4](https://github.com/panbanda/omen/compare/omen-v1.4.3...omen-v1.4.4) (2025-12-02)


### Bug Fixes

* **mcp:** use identifier field and shorten description for registry ([0f7e1db](https://github.com/panbanda/omen/commit/0f7e1db6b45277f427a7630cd103391d5673321a))

## [1.4.3](https://github.com/panbanda/omen/compare/omen-v1.4.2...omen-v1.4.3) (2025-12-02)


### Bug Fixes

* **mcp:** migrate manifest to schema version 2025-10-17 ([52e77dd](https://github.com/panbanda/omen/commit/52e77ddd5d04b7f5f252b887f4100b5038d83f8b))

## [1.4.2](https://github.com/panbanda/omen/compare/omen-v1.4.1...omen-v1.4.2) (2025-12-02)


### Bug Fixes

* **release:** strip omen-v prefix from archive names ([015b2be](https://github.com/panbanda/omen/commit/015b2be24d522026b94e5a38ab3652172ff17383))

## [1.4.1](https://github.com/panbanda/omen/compare/omen-v1.4.0...omen-v1.4.1) (2025-12-02)


### Bug Fixes

* **ci:** add --repo flag to gh release download in mcp-registry job ([ffabb4a](https://github.com/panbanda/omen/commit/ffabb4a7ee313a1cfa64399fdce3a8e68637cf49))

## [1.4.0](https://github.com/panbanda/omen/compare/omen-v1.3.2...omen-v1.4.0) (2025-12-02)


### Features

* **mcp:** add --manifest flag to generate server.json dynamically ([4593123](https://github.com/panbanda/omen/commit/4593123a18c2077e05c37720b4bbb6be108a5e73))


### Bug Fixes

* **ci:** use mcp-publisher CLI instead of GoReleaser for MCP registry ([836f293](https://github.com/panbanda/omen/commit/836f2935ea63c850ab02ad0afbf4e8348f41fd22))
* **mcp:** change --manifest flag to manifest subcommand ([31efb9c](https://github.com/panbanda/omen/commit/31efb9c3b5d088a7c160e11ad0a49db936226b1e))

## [1.3.2](https://github.com/panbanda/omen/compare/omen-v1.3.1...omen-v1.3.2) (2025-12-02)


### Bug Fixes

* **ci:** use trimprefix for Docker image version tags ([9ccfcac](https://github.com/panbanda/omen/commit/9ccfcac051ff8e1d869b1847a8c16b77f3aee2a9))

## [1.3.1](https://github.com/panbanda/omen/compare/omen-v1.3.0...omen-v1.3.1) (2025-12-02)


### Bug Fixes

* **ci:** fix MCP and Docker release issues ([a0dcb79](https://github.com/panbanda/omen/commit/a0dcb79607fac78ef78babaf82789531ce6f77b2))

## [1.3.0](https://github.com/panbanda/omen/compare/omen-v1.2.1...omen-v1.3.0) (2025-12-02)


### Features

* **ci:** add MCP registry publishing with Docker images ([535c126](https://github.com/panbanda/omen/commit/535c1267ebf197433caa0208ea7dd56ba39a6a5c))
* **ci:** add MCP registry publishing with Docker images ([03a2bb6](https://github.com/panbanda/omen/commit/03a2bb685d898abedbb4f5008a9f998dd9d9b828))
* **cli:** add init and config commands ([6088cea](https://github.com/panbanda/omen/commit/6088cea6a0ad41b29e24508f421bdd95b289cb7d))


### Bug Fixes

* **cli:** add init and config commands, remove .omen.* config support ([9403df4](https://github.com/panbanda/omen/commit/9403df4e7c9c5b166121e0602edc3b12a9673621))

## [1.2.1](https://github.com/panbanda/omen/compare/omen-v1.2.0...omen-v1.2.1) (2025-12-02)


### Bug Fixes

* **graph:** add Ruby/Python class dependency detection for smells analyzer ([ea33cad](https://github.com/panbanda/omen/commit/ea33cad008ac621bfbb8a117005c47f1e06df8dd))
* **graph:** add Ruby/Python class dependency detection for smells analyzer ([06f5499](https://github.com/panbanda/omen/commit/06f5499aafed08e6aa528c1a7741afb505504a60))

## [1.2.0](https://github.com/panbanda/omen/compare/omen-v1.1.0...omen-v1.2.0) (2025-12-01)


### Features

* **cli:** expand full analysis with 6 additional analyzers ([11c16bb](https://github.com/panbanda/omen/commit/11c16bbf89a03b45a8eaf6b75679ae098c98e5bf))
* **cli:** expand full analysis with 6 additional analyzers ([31666df](https://github.com/panbanda/omen/commit/31666df8c77f3184fbfcebb0a0e25a16f2881f69))

## [1.1.0](https://github.com/panbanda/omen/compare/omen-v1.0.0...omen-v1.1.0) (2025-12-01)


### Features

* **analyzer:** add feature flag detection ([3540b25](https://github.com/panbanda/omen/commit/3540b252bdce2cf9670d50f55d9c58b416b8207b))
* **analyzer:** add feature flag detection ([1aad95c](https://github.com/panbanda/omen/commit/1aad95c342f62559a0dda74ba11226e372c23e9c))
* **mcp:** add flag-audit prompt template ([e54beec](https://github.com/panbanda/omen/commit/e54beecf47740fa99b4e1f078824bc33ada4b603))

## 1.0.0 (2025-12-01)


### ⚠ BREAKING CHANGES

* **analyzer:** Halstead metrics removed from complexity analysis. Use cognitive complexity instead.
* **defect:** Risk levels changed from 4 to 3 (removed RiskCritical). Probability values now use sigmoid transformation producing different output values than previous linear calculation.

### Features

* **analyzer:** add advanced analysis capabilities ([b006d4c](https://github.com/panbanda/omen/commit/b006d4c6ae9d67a272a03956f8b5d4b34fab6244))
* **analyzer:** add advanced analysis capabilities ([78c2a62](https://github.com/panbanda/omen/commit/78c2a620d1d63c2f800cf980533cc5fadfc3fe8b))
* **analyzer:** add PMAT-compatible duplicate detection ([5003425](https://github.com/panbanda/omen/commit/500342590f5a6cf9ebf88d0006e06087167ed27b))
* **analyzer:** add PMAT-compatible duplicate detection ([af09a95](https://github.com/panbanda/omen/commit/af09a9578fdbc929d79f90d09bcd9cd93b01f5bd))
* **analyzer:** add research-backed analysis enhancements ([8795745](https://github.com/panbanda/omen/commit/879574544d2c767f491ec38eae8be21799f8ee04))
* **analyzer:** add research-backed analysis enhancements ([6dfcf29](https://github.com/panbanda/omen/commit/6dfcf294a91ab4ef2ad5a23135f341154d95adf7))
* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([6ee8f96](https://github.com/panbanda/omen/commit/6ee8f96ab766ff38b230ba95fe1e30b8b1d5eb5f))
* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([8df948e](https://github.com/panbanda/omen/commit/8df948e8eeba4fccae356a5abb32f1ee9063e36a))
* **churn:** add hotspot and stable file detection ([863a6ea](https://github.com/panbanda/omen/commit/863a6ea5950e2399ca69ec527ec2b31008434b68))
* **churn:** add hotspot and stable file detection ([efe13c4](https://github.com/panbanda/omen/commit/efe13c41ec8f754931a57114d214625afd379dc5))
* **ci:** add release-please for automated releases ([40754bd](https://github.com/panbanda/omen/commit/40754bde0af216ea4ea018fc646868562246efe1))
* **complexity:** add Halstead software science metrics ([797399c](https://github.com/panbanda/omen/commit/797399c21c4c723a818b5780fd8f72c5b2037f92))
* **complexity:** add Halstead software science metrics ([ca06165](https://github.com/panbanda/omen/commit/ca061652fba19d7ed8bc6ad8a94f9d73e5edac96))
* **complexity:** add pmat-compatible models and tests ([d980808](https://github.com/panbanda/omen/commit/d98080863e7b13881692680cd31c73aae27dd60f))
* **deadcode:** add call graph and BFS reachability analysis ([1cc52ad](https://github.com/panbanda/omen/commit/1cc52ad713f5a0b106dd2309659d7eeb0b5a0f84))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([c098ad8](https://github.com/panbanda/omen/commit/c098ad830548c43e0bcf87ebd7da53386086e919))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([ab49bfd](https://github.com/panbanda/omen/commit/ab49bfd5cadc36ecd94c38a02f62652c922f64bb))
* **defect:** implement PMAT-compatible defect prediction algorithm ([3a3530b](https://github.com/panbanda/omen/commit/3a3530bb790c2997e71d26f250c681bef80f6e43))
* **defect:** PMAT-compatible defect prediction algorithm ([f11337e](https://github.com/panbanda/omen/commit/f11337e8ec261d01a1c7ec1cfb4934cda09f9d73))
* **duplicates:** align duplicate detection with pmat implementation ([0ec0b0f](https://github.com/panbanda/omen/commit/0ec0b0fbb02c21876934886131a178117196e34c))
* **graph:** integrate gonum for graph algorithms ([1ed85d7](https://github.com/panbanda/omen/commit/1ed85d79f79dd016aaa726dbd60f0f87fc8d48a0))
* initial implementation of omen multi-language code analyzer ([832d2bc](https://github.com/panbanda/omen/commit/832d2bcbde956b59e108171bb78a712715cc320d))
* **mcp:** add analyze_changes and analyze_smells tools ([18b266a](https://github.com/panbanda/omen/commit/18b266aad050a768adcb023d1ae3001690c8d8ad))
* **mcp:** add analyze_changes and analyze_smells tools ([88da6cc](https://github.com/panbanda/omen/commit/88da6cce367189914b7e9ce4509f3ee09e004dbe))
* **mcp:** add Go template support for prompts with frontmatter defaults ([287a4d3](https://github.com/panbanda/omen/commit/287a4d3d2f6d4c999ffb12a7f8829e5a6919f2ad))
* **mcp:** add Go template support for prompts with frontmatter defaults ([6d19914](https://github.com/panbanda/omen/commit/6d1991404012b15054bb11f96d0a7f9aa3cdae8d))
* **mcp:** add MCP server for LLM tool integration ([518b378](https://github.com/panbanda/omen/commit/518b3780982949b6d5442239712089584762b62a))
* **mcp:** add MCP server for LLM tool integration ([52c2708](https://github.com/panbanda/omen/commit/52c27088a01eb4b5765e574e64491d1f2039bc80))
* **mcp:** add missing CLI parameters to tool inputs ([d6a9a3c](https://github.com/panbanda/omen/commit/d6a9a3cd29a3252b033a561a15ea9cd566b095da))
* **mcp:** add prompts and skills plugin ([0326af1](https://github.com/panbanda/omen/commit/0326af1da931c83db1fa9aa016051bc425a53d6a))
* **mcp:** add prompts and skills plugin ([bf12602](https://github.com/panbanda/omen/commit/bf12602a949db3e77eb9a51c0c55edd1241ca381))
* **satd:** add PMAT-compatible strict mode, test block tracking, and AST context ([68452db](https://github.com/panbanda/omen/commit/68452db332d8009b77cf0a80f977aace461cea9c))
* **satd:** add severity adjustment, context hash, and file exclusion ([9f4032e](https://github.com/panbanda/omen/commit/9f4032e1a7fd2b83768e5fec1bf7f5912845427a))
* **satd:** add severity adjustment, context hash, and file exclusion ([dddd1f3](https://github.com/panbanda/omen/commit/dddd1f3029d7ab5be7a003ac0e9f48ffb2e8a405))
* **tdg:** port PMAT scoring system with 0-100 scale ([8ce8c02](https://github.com/panbanda/omen/commit/8ce8c02776207a1b1dd8dea5795c64c0b9ed6533))
* **tdg:** port PMAT scoring system with 0-100 scale ([b4e2eb5](https://github.com/panbanda/omen/commit/b4e2eb5d4b539cc4938776a79354e8eeb4392739))
* **tdg:** update scale to 0-5 and add coupling/domain risk ([9d9f743](https://github.com/panbanda/omen/commit/9d9f743a860cb5ce6c060c2472ea3d3b471a9619))
* trigger 0.2.0 release ([525996b](https://github.com/panbanda/omen/commit/525996b8760591070a51682b65c00ec5e00ef084))
* trigger 0.2.0 release ([a24d9bf](https://github.com/panbanda/omen/commit/a24d9bfd0a7cd389cad4327da8b0f666c9b566b4))


### Bug Fixes

* added tip instead of bold ([c0efa24](https://github.com/panbanda/omen/commit/c0efa24ff00dcf54d45a04822addc2bac10891ac))
* address issues from comprehensive code review ([71ccb03](https://github.com/panbanda/omen/commit/71ccb034170f7a7acffd297e6e1ddfac9463c675))
* address issues from comprehensive code review ([d9ad7f7](https://github.com/panbanda/omen/commit/d9ad7f78657d5f9b9383e68056760b8e22e40e91))
* address issues from comprehensive code review ([944bb2a](https://github.com/panbanda/omen/commit/944bb2a4a27dcfe021123a895db9abde20b25a5c))
* address issues from comprehensive code review ([54c193d](https://github.com/panbanda/omen/commit/54c193df859e6088e67eb84a164cf1d6dd0e8ed0))
* address issues from comprehensive code review ([26d6878](https://github.com/panbanda/omen/commit/26d6878e0ff54046f3997b3200106f7ac0307e24))
* **analyzer:** address code review feedback ([6036114](https://github.com/panbanda/omen/commit/6036114821ae78d0822c5c5d48042f3c23455bd3))
* **churn:** align JSON output with pmat reference implementation ([7b80f50](https://github.com/panbanda/omen/commit/7b80f506f10e0af5afdb71dae1ad982121d42147))
* **churn:** align JSON output with pmat reference implementation ([0f75b8d](https://github.com/panbanda/omen/commit/0f75b8d93c7a10906ccf2d9940ba6085b8ab0b9d))
* **ci:** add concurrency control to release workflow ([345fc62](https://github.com/panbanda/omen/commit/345fc62bbc2917d38a2a51f340d76b29241e24f0))
* **ci:** add concurrency control to release workflow ([ada1beb](https://github.com/panbanda/omen/commit/ada1bebeccbe2b09aafbf15d1200c592e8c7c2fa))
* **ci:** add golangci-lint config and fix test data races ([cd1c3b7](https://github.com/panbanda/omen/commit/cd1c3b7d15adbae085ea93e7547f222495498818))
* **ci:** checkout release tag for GoReleaser ([4dadbe3](https://github.com/panbanda/omen/commit/4dadbe3981671dbd0a40f2f9b201538a271e01df))
* **ci:** correct release-please output variable for root package ([a072ec4](https://github.com/panbanda/omen/commit/a072ec46b57d64ec4bde8782b3979207228f5755))
* **ci:** correct release-please output variable for root package ([da83f29](https://github.com/panbanda/omen/commit/da83f295775d3d274453a61c517e060dfa50dbe5))
* **ci:** replace goreleaser homebrew with manual formula generation ([b911b13](https://github.com/panbanda/omen/commit/b911b13b57a472e67a5cb0b3f8686ce5b5f30509))
* **ci:** reset release-please to v1.0.0 ([07e7491](https://github.com/panbanda/omen/commit/07e74912cd044223021904e731895f349ec3e4e9))
* **ci:** reset release-please to v1.0.0 ([e716e09](https://github.com/panbanda/omen/commit/e716e09dd83322856c8e9f80123117bfd2156f9e))
* **ci:** resolve workflow failures ([e7b384a](https://github.com/panbanda/omen/commit/e7b384ae563744754eb43824cd8e71f4950fe705))
* **ci:** simplify to stable Go on Linux and macOS only ([5cb11f5](https://github.com/panbanda/omen/commit/5cb11f53c9e73286dd4b7f7211b053ec5c659697))
* **ci:** use --single-target with per-arch matrix jobs ([0394e6c](https://github.com/panbanda/omen/commit/0394e6c60c7519a5869ec3cca1826b0b2541ac4c))
* **ci:** use builds.skip with Runtime.Goos template ([44538de](https://github.com/panbanda/omen/commit/44538de5e712efcf493ad43f2367b6c44e5f0c0a))
* **ci:** use Go 1.25 across workflow and go.mod ([b3ee14e](https://github.com/panbanda/omen/commit/b3ee14e624d05f0681e5467dcf100613e4ada26a))
* **ci:** use macos-15-intel instead of macos-15-large ([a65dd86](https://github.com/panbanda/omen/commit/a65dd86d2bad265e2f0e5a21b46b1cf94068f75e))
* **ci:** use matrix builds for CGO cross-compilation ([fae3508](https://github.com/panbanda/omen/commit/fae350885da274bc6de57ef68542e37377cc081a))
* **ci:** use matrix builds for CGO cross-compilation ([909af82](https://github.com/panbanda/omen/commit/909af82b3a763d580d6fac757e81f8a227d0ceb7))
* **ci:** use per-target builds with skip conditions ([29c617f](https://github.com/panbanda/omen/commit/29c617f40fc5a78b03980bde621f30c1d5fe3500))
* **ci:** use per-target checksum filenames ([35428d0](https://github.com/panbanda/omen/commit/35428d0eb2f214534983db2275062edb5b2ed08a))
* **ci:** use Runtime.Goos for build filtering ([8c52192](https://github.com/panbanda/omen/commit/8c521924beef9f868b2d0c77d18b6b18260df8a6))
* **ci:** use simple v-prefix for CLI release tags ([41bd100](https://github.com/panbanda/omen/commit/41bd10055f96e16dae4d69ffeceaef12772219b5))
* **ci:** use simple v-prefix for CLI release tags ([485cf0d](https://github.com/panbanda/omen/commit/485cf0d798fae21b9ffc99ffdb331b26fc1f5ba1))
* **cli:** handle trailing flags after positional arguments ([e8ea822](https://github.com/panbanda/omen/commit/e8ea8227b0492da91a1c64ce6d179141b24c3069))
* **cli:** handle trailing flags after positional arguments ([366523b](https://github.com/panbanda/omen/commit/366523b0fbab84660fb4b2c3c2ac555be22de892))
* **deadcode:** restructure JSON output to match pmat format ([6ca4568](https://github.com/panbanda/omen/commit/6ca4568480bcf6daedc2e7efd22ed499a3a64858))
* **deadcode:** restructure JSON output to match pmat format ([b4c68b3](https://github.com/panbanda/omen/commit/b4c68b38d9b33d22fcf15374dabf27caea21ab38))
* **defect:** align JSON output with pmat format ([2d7d417](https://github.com/panbanda/omen/commit/2d7d417992a928f498808f5da8b5fcf90a570d71))
* **defect:** align JSON output with pmat format ([85f5ba3](https://github.com/panbanda/omen/commit/85f5ba398c08b979744e53fa0311297e8eb5504d))
* **duplicates:** align JSON output with pmat format ([68a17d1](https://github.com/panbanda/omen/commit/68a17d1526f3c90c9fc7d5147ffa631becf5adb4))
* **duplicates:** align JSON output with pmat format ([7c7dc2c](https://github.com/panbanda/omen/commit/7c7dc2c7a94286abd154f0e8ff967bcf9c388da3))
* **duplicates:** fix race condition in identifier canonicalization ([3af00f1](https://github.com/panbanda/omen/commit/3af00f1186fa6307235e80fffd2d4fbb4c7b3166))
* final release trigger ([ed5cf8b](https://github.com/panbanda/omen/commit/ed5cf8baf4e9afc65cfe73a429ee98ee8290182c))
* final release trigger ([0e9eb61](https://github.com/panbanda/omen/commit/0e9eb618f00df0e6c00db5c31f4ff4549aa0b602))
* **hotspot:** use geometric mean with CDF normalization for scoring ([594b6e9](https://github.com/panbanda/omen/commit/594b6e916f996b8901e755bc97dfe9134b3bdadd))
* **hotspot:** use geometric mean with CDF normalization for scoring ([06a53a5](https://github.com/panbanda/omen/commit/06a53a509f9c44952d2e26c1d855a40c7306a79f))
* **jit:** correct temporal ordering for state-dependent metrics ([61d6f61](https://github.com/panbanda/omen/commit/61d6f611288488c4d4d81fbcf372482137c80d93))
* **jit:** correct temporal ordering for state-dependent metrics ([f42f810](https://github.com/panbanda/omen/commit/f42f810af2400db753667ec19f19ff0591a16f1b))
* **output:** enable toon format serialization for all model types ([1fda456](https://github.com/panbanda/omen/commit/1fda456b7722653866cbeac91eae3bfa8a696cf6))
* **output:** enable toon format serialization for all model types ([d39c952](https://github.com/panbanda/omen/commit/d39c952d98c322ba523541b7d7f941b3534d0eae))
* **readme:** correct badge URLs to panbanda/omen ([533626f](https://github.com/panbanda/omen/commit/533626f04e3fa8128c456084956835feba8fc72f))
* **readme:** correct badge URLs to panbanda/omen ([d8ea557](https://github.com/panbanda/omen/commit/d8ea5570afcce378906f72c58563ac501cd7aca3))
* **release:** configure GoReleaser to append to existing release ([5ff11cf](https://github.com/panbanda/omen/commit/5ff11cfc5a81ff6edcf0c75a1a3887e8436a3385))
* **release:** reset CLI version to 0.1.0 ([796f5c4](https://github.com/panbanda/omen/commit/796f5c4356fb81cad97717bd0ddb2108ee93aabf))
* **release:** reset CLI versioning to 0.1.0 ([0b090c6](https://github.com/panbanda/omen/commit/0b090c6e080304ef3e01c5463607df739f08863c))
* reset manifest to 4.0.0 ([f1736e3](https://github.com/panbanda/omen/commit/f1736e31828d28b48f4774cf90a4d472c5e48013))
* reset manifest to 4.0.0 ([f72dd84](https://github.com/panbanda/omen/commit/f72dd84ed9bbedd8f411e11f24f207ee5db6382b))
* resolve security, performance, and correctness issues from code review ([cf1ff03](https://github.com/panbanda/omen/commit/cf1ff0366845b60f7906eb0ae3948d15a47e5330))
* retrigger release-please ([83a725c](https://github.com/panbanda/omen/commit/83a725ca2450bffae12f4a87ab42286cd864efb5))
* retrigger release-please ([3949a4f](https://github.com/panbanda/omen/commit/3949a4fa56838cc73ec48ef4b014555cbef97630))
* **satd:** add files_with_satd to summary for pmat compatibility ([4321269](https://github.com/panbanda/omen/commit/432126944b35c552c55988136531fb125c623973))
* **satd:** add files_with_satd to summary for pmat compatibility ([4f2cd4f](https://github.com/panbanda/omen/commit/4f2cd4fb69f8206a115f38670c6f90b56639f26a))
* **tdg:** align JSON output with pmat reference implementation ([d640a07](https://github.com/panbanda/omen/commit/d640a0724ca8eece3cada537543a0d1d7cc1aa43))
* **tdg:** align JSON output with pmat reference implementation ([ae4ad5d](https://github.com/panbanda/omen/commit/ae4ad5d9971b212a4dd6fe539adba38193dce25c))
* trigger release ([4b99bd1](https://github.com/panbanda/omen/commit/4b99bd1f05a556b009e286a55812c12a2909e98b))


### Performance Improvements

* **analyzer:** move map allocations to package level ([f58b2d5](https://github.com/panbanda/omen/commit/f58b2d54a30e5f869a6db793a193180958780a18))
* **analyzer:** optimize context command for large codebases ([6437c83](https://github.com/panbanda/omen/commit/6437c83ba3fa46e50d1b89a5b1db56a561743519))
* **analyzer:** optimize context command for large codebases ([7d072ca](https://github.com/panbanda/omen/commit/7d072ca8064e138b24c7cb9f738669b066d1d2dd))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([00203e0](https://github.com/panbanda/omen/commit/00203e0dd18093f1691bbece4188644ea523e1d6))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([5e08d83](https://github.com/panbanda/omen/commit/5e08d83894066f0188776423049a7b44530f8209))
* **analyzer:** optimize performance and add PMAT compatibility ([38a4659](https://github.com/panbanda/omen/commit/38a46592dec0c7155946c651f530f1f42d76a032))
* **analyzer:** optimize performance and add PMAT compatibility ([4c77afd](https://github.com/panbanda/omen/commit/4c77afdb8451656997af8281022f9b17a9f248a7))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([786e5f5](https://github.com/panbanda/omen/commit/786e5f5bb022ca24a9cfdf149a68421735cc5f03))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([1d77a65](https://github.com/panbanda/omen/commit/1d77a65dd301e62d84bf1e4b2be5d16daad9046b))
* **analyzer:** use indexed lookup for function call matching ([0ea2be2](https://github.com/panbanda/omen/commit/0ea2be289fc300baab419b3ca2c35f1793985ce2))
* **ownership:** use native git blame for 100x+ speedup ([0f7cc3c](https://github.com/panbanda/omen/commit/0f7cc3cc01e7941e8febbc1bb78ac4e09f7b0993))
* **ownership:** use native git blame for 100x+ speedup ([7e2a551](https://github.com/panbanda/omen/commit/7e2a5516cd4e8c295feeae78e49b047e4c215e2f))

## [4.3.0](https://github.com/panbanda/omen/compare/v4.2.0...v4.3.0) (2025-12-01)


### Features

* **mcp:** add Go template support for prompts with frontmatter defaults ([287a4d3](https://github.com/panbanda/omen/commit/287a4d3d2f6d4c999ffb12a7f8829e5a6919f2ad))
* **mcp:** add Go template support for prompts with frontmatter defaults ([6d19914](https://github.com/panbanda/omen/commit/6d1991404012b15054bb11f96d0a7f9aa3cdae8d))


### Bug Fixes

* **ci:** add concurrency control to release workflow ([345fc62](https://github.com/panbanda/omen/commit/345fc62bbc2917d38a2a51f340d76b29241e24f0))
* **ci:** add concurrency control to release workflow ([ada1beb](https://github.com/panbanda/omen/commit/ada1bebeccbe2b09aafbf15d1200c592e8c7c2fa))
* **jit:** correct temporal ordering for state-dependent metrics ([61d6f61](https://github.com/panbanda/omen/commit/61d6f611288488c4d4d81fbcf372482137c80d93))
* **jit:** correct temporal ordering for state-dependent metrics ([f42f810](https://github.com/panbanda/omen/commit/f42f810af2400db753667ec19f19ff0591a16f1b))


### Performance Improvements

* **ownership:** use native git blame for 100x+ speedup ([0f7cc3c](https://github.com/panbanda/omen/commit/0f7cc3cc01e7941e8febbc1bb78ac4e09f7b0993))
* **ownership:** use native git blame for 100x+ speedup ([7e2a551](https://github.com/panbanda/omen/commit/7e2a5516cd4e8c295feeae78e49b047e4c215e2f))

## [4.2.0](https://github.com/panbanda/omen/compare/v4.1.0...v4.2.0) (2025-12-01)


### Features

* **mcp:** add analyze_changes and analyze_smells tools ([18b266a](https://github.com/panbanda/omen/commit/18b266aad050a768adcb023d1ae3001690c8d8ad))
* **mcp:** add analyze_changes and analyze_smells tools ([88da6cc](https://github.com/panbanda/omen/commit/88da6cce367189914b7e9ce4509f3ee09e004dbe))

## [4.1.0](https://github.com/panbanda/omen/compare/v4.0.0...v4.1.0) (2025-12-01)


### Features

* trigger 0.2.0 release ([525996b](https://github.com/panbanda/omen/commit/525996b8760591070a51682b65c00ec5e00ef084))
* trigger 0.2.0 release ([a24d9bf](https://github.com/panbanda/omen/commit/a24d9bfd0a7cd389cad4327da8b0f666c9b566b4))


### Bug Fixes

* final release trigger ([ed5cf8b](https://github.com/panbanda/omen/commit/ed5cf8baf4e9afc65cfe73a429ee98ee8290182c))
* final release trigger ([0e9eb61](https://github.com/panbanda/omen/commit/0e9eb618f00df0e6c00db5c31f4ff4549aa0b602))
* **release:** reset CLI version to 0.1.0 ([796f5c4](https://github.com/panbanda/omen/commit/796f5c4356fb81cad97717bd0ddb2108ee93aabf))
* **release:** reset CLI versioning to 0.1.0 ([0b090c6](https://github.com/panbanda/omen/commit/0b090c6e080304ef3e01c5463607df739f08863c))
* reset manifest to 4.0.0 ([f1736e3](https://github.com/panbanda/omen/commit/f1736e31828d28b48f4774cf90a4d472c5e48013))
* reset manifest to 4.0.0 ([f72dd84](https://github.com/panbanda/omen/commit/f72dd84ed9bbedd8f411e11f24f207ee5db6382b))
* retrigger release-please ([83a725c](https://github.com/panbanda/omen/commit/83a725ca2450bffae12f4a87ab42286cd864efb5))
* retrigger release-please ([3949a4f](https://github.com/panbanda/omen/commit/3949a4fa56838cc73ec48ef4b014555cbef97630))

## [4.0.0](https://github.com/panbanda/omen/compare/v3.0.1...v4.0.0) (2025-11-30)


### ⚠ BREAKING CHANGES

* **analyzer:** Halstead metrics removed from complexity analysis. Use cognitive complexity instead.
* **defect:** Risk levels changed from 4 to 3 (removed RiskCritical). Probability values now use sigmoid transformation producing different output values than previous linear calculation.

### Features

* **analyzer:** add advanced analysis capabilities ([b006d4c](https://github.com/panbanda/omen/commit/b006d4c6ae9d67a272a03956f8b5d4b34fab6244))
* **analyzer:** add advanced analysis capabilities ([78c2a62](https://github.com/panbanda/omen/commit/78c2a620d1d63c2f800cf980533cc5fadfc3fe8b))
* **analyzer:** add PMAT-compatible duplicate detection ([5003425](https://github.com/panbanda/omen/commit/500342590f5a6cf9ebf88d0006e06087167ed27b))
* **analyzer:** add PMAT-compatible duplicate detection ([af09a95](https://github.com/panbanda/omen/commit/af09a9578fdbc929d79f90d09bcd9cd93b01f5bd))
* **analyzer:** add research-backed analysis enhancements ([8795745](https://github.com/panbanda/omen/commit/879574544d2c767f491ec38eae8be21799f8ee04))
* **analyzer:** add research-backed analysis enhancements ([6dfcf29](https://github.com/panbanda/omen/commit/6dfcf294a91ab4ef2ad5a23135f341154d95adf7))
* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([6ee8f96](https://github.com/panbanda/omen/commit/6ee8f96ab766ff38b230ba95fe1e30b8b1d5eb5f))
* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([8df948e](https://github.com/panbanda/omen/commit/8df948e8eeba4fccae356a5abb32f1ee9063e36a))
* **churn:** add hotspot and stable file detection ([863a6ea](https://github.com/panbanda/omen/commit/863a6ea5950e2399ca69ec527ec2b31008434b68))
* **churn:** add hotspot and stable file detection ([efe13c4](https://github.com/panbanda/omen/commit/efe13c41ec8f754931a57114d214625afd379dc5))
* **ci:** add release-please for automated releases ([40754bd](https://github.com/panbanda/omen/commit/40754bde0af216ea4ea018fc646868562246efe1))
* **complexity:** add Halstead software science metrics ([797399c](https://github.com/panbanda/omen/commit/797399c21c4c723a818b5780fd8f72c5b2037f92))
* **complexity:** add Halstead software science metrics ([ca06165](https://github.com/panbanda/omen/commit/ca061652fba19d7ed8bc6ad8a94f9d73e5edac96))
* **complexity:** add pmat-compatible models and tests ([d980808](https://github.com/panbanda/omen/commit/d98080863e7b13881692680cd31c73aae27dd60f))
* **deadcode:** add call graph and BFS reachability analysis ([1cc52ad](https://github.com/panbanda/omen/commit/1cc52ad713f5a0b106dd2309659d7eeb0b5a0f84))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([c098ad8](https://github.com/panbanda/omen/commit/c098ad830548c43e0bcf87ebd7da53386086e919))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([ab49bfd](https://github.com/panbanda/omen/commit/ab49bfd5cadc36ecd94c38a02f62652c922f64bb))
* **defect:** implement PMAT-compatible defect prediction algorithm ([3a3530b](https://github.com/panbanda/omen/commit/3a3530bb790c2997e71d26f250c681bef80f6e43))
* **defect:** PMAT-compatible defect prediction algorithm ([f11337e](https://github.com/panbanda/omen/commit/f11337e8ec261d01a1c7ec1cfb4934cda09f9d73))
* **duplicates:** align duplicate detection with pmat implementation ([0ec0b0f](https://github.com/panbanda/omen/commit/0ec0b0fbb02c21876934886131a178117196e34c))
* **graph:** integrate gonum for graph algorithms ([1ed85d7](https://github.com/panbanda/omen/commit/1ed85d79f79dd016aaa726dbd60f0f87fc8d48a0))
* initial implementation of omen multi-language code analyzer ([832d2bc](https://github.com/panbanda/omen/commit/832d2bcbde956b59e108171bb78a712715cc320d))
* **mcp:** add MCP server for LLM tool integration ([518b378](https://github.com/panbanda/omen/commit/518b3780982949b6d5442239712089584762b62a))
* **mcp:** add MCP server for LLM tool integration ([52c2708](https://github.com/panbanda/omen/commit/52c27088a01eb4b5765e574e64491d1f2039bc80))
* **mcp:** add missing CLI parameters to tool inputs ([d6a9a3c](https://github.com/panbanda/omen/commit/d6a9a3cd29a3252b033a561a15ea9cd566b095da))
* **mcp:** add prompts and skills plugin ([0326af1](https://github.com/panbanda/omen/commit/0326af1da931c83db1fa9aa016051bc425a53d6a))
* **mcp:** add prompts and skills plugin ([bf12602](https://github.com/panbanda/omen/commit/bf12602a949db3e77eb9a51c0c55edd1241ca381))
* **satd:** add PMAT-compatible strict mode, test block tracking, and AST context ([68452db](https://github.com/panbanda/omen/commit/68452db332d8009b77cf0a80f977aace461cea9c))
* **satd:** add severity adjustment, context hash, and file exclusion ([9f4032e](https://github.com/panbanda/omen/commit/9f4032e1a7fd2b83768e5fec1bf7f5912845427a))
* **satd:** add severity adjustment, context hash, and file exclusion ([dddd1f3](https://github.com/panbanda/omen/commit/dddd1f3029d7ab5be7a003ac0e9f48ffb2e8a405))
* **tdg:** port PMAT scoring system with 0-100 scale ([8ce8c02](https://github.com/panbanda/omen/commit/8ce8c02776207a1b1dd8dea5795c64c0b9ed6533))
* **tdg:** port PMAT scoring system with 0-100 scale ([b4e2eb5](https://github.com/panbanda/omen/commit/b4e2eb5d4b539cc4938776a79354e8eeb4392739))
* **tdg:** update scale to 0-5 and add coupling/domain risk ([9d9f743](https://github.com/panbanda/omen/commit/9d9f743a860cb5ce6c060c2472ea3d3b471a9619))


### Bug Fixes

* added tip instead of bold ([c0efa24](https://github.com/panbanda/omen/commit/c0efa24ff00dcf54d45a04822addc2bac10891ac))
* address issues from comprehensive code review ([71ccb03](https://github.com/panbanda/omen/commit/71ccb034170f7a7acffd297e6e1ddfac9463c675))
* address issues from comprehensive code review ([d9ad7f7](https://github.com/panbanda/omen/commit/d9ad7f78657d5f9b9383e68056760b8e22e40e91))
* address issues from comprehensive code review ([944bb2a](https://github.com/panbanda/omen/commit/944bb2a4a27dcfe021123a895db9abde20b25a5c))
* address issues from comprehensive code review ([54c193d](https://github.com/panbanda/omen/commit/54c193df859e6088e67eb84a164cf1d6dd0e8ed0))
* address issues from comprehensive code review ([26d6878](https://github.com/panbanda/omen/commit/26d6878e0ff54046f3997b3200106f7ac0307e24))
* **analyzer:** address code review feedback ([6036114](https://github.com/panbanda/omen/commit/6036114821ae78d0822c5c5d48042f3c23455bd3))
* **churn:** align JSON output with pmat reference implementation ([7b80f50](https://github.com/panbanda/omen/commit/7b80f506f10e0af5afdb71dae1ad982121d42147))
* **churn:** align JSON output with pmat reference implementation ([0f75b8d](https://github.com/panbanda/omen/commit/0f75b8d93c7a10906ccf2d9940ba6085b8ab0b9d))
* **ci:** add golangci-lint config and fix test data races ([cd1c3b7](https://github.com/panbanda/omen/commit/cd1c3b7d15adbae085ea93e7547f222495498818))
* **ci:** checkout release tag for GoReleaser ([4dadbe3](https://github.com/panbanda/omen/commit/4dadbe3981671dbd0a40f2f9b201538a271e01df))
* **ci:** correct release-please output variable for root package ([a072ec4](https://github.com/panbanda/omen/commit/a072ec46b57d64ec4bde8782b3979207228f5755))
* **ci:** correct release-please output variable for root package ([da83f29](https://github.com/panbanda/omen/commit/da83f295775d3d274453a61c517e060dfa50dbe5))
* **ci:** replace goreleaser homebrew with manual formula generation ([b911b13](https://github.com/panbanda/omen/commit/b911b13b57a472e67a5cb0b3f8686ce5b5f30509))
* **ci:** resolve workflow failures ([e7b384a](https://github.com/panbanda/omen/commit/e7b384ae563744754eb43824cd8e71f4950fe705))
* **ci:** simplify to stable Go on Linux and macOS only ([5cb11f5](https://github.com/panbanda/omen/commit/5cb11f53c9e73286dd4b7f7211b053ec5c659697))
* **ci:** use --single-target with per-arch matrix jobs ([0394e6c](https://github.com/panbanda/omen/commit/0394e6c60c7519a5869ec3cca1826b0b2541ac4c))
* **ci:** use builds.skip with Runtime.Goos template ([44538de](https://github.com/panbanda/omen/commit/44538de5e712efcf493ad43f2367b6c44e5f0c0a))
* **ci:** use Go 1.25 across workflow and go.mod ([b3ee14e](https://github.com/panbanda/omen/commit/b3ee14e624d05f0681e5467dcf100613e4ada26a))
* **ci:** use macos-15-intel instead of macos-15-large ([a65dd86](https://github.com/panbanda/omen/commit/a65dd86d2bad265e2f0e5a21b46b1cf94068f75e))
* **ci:** use matrix builds for CGO cross-compilation ([fae3508](https://github.com/panbanda/omen/commit/fae350885da274bc6de57ef68542e37377cc081a))
* **ci:** use matrix builds for CGO cross-compilation ([909af82](https://github.com/panbanda/omen/commit/909af82b3a763d580d6fac757e81f8a227d0ceb7))
* **ci:** use per-target builds with skip conditions ([29c617f](https://github.com/panbanda/omen/commit/29c617f40fc5a78b03980bde621f30c1d5fe3500))
* **ci:** use per-target checksum filenames ([35428d0](https://github.com/panbanda/omen/commit/35428d0eb2f214534983db2275062edb5b2ed08a))
* **ci:** use Runtime.Goos for build filtering ([8c52192](https://github.com/panbanda/omen/commit/8c521924beef9f868b2d0c77d18b6b18260df8a6))
* **ci:** use simple v-prefix for CLI release tags ([41bd100](https://github.com/panbanda/omen/commit/41bd10055f96e16dae4d69ffeceaef12772219b5))
* **ci:** use simple v-prefix for CLI release tags ([485cf0d](https://github.com/panbanda/omen/commit/485cf0d798fae21b9ffc99ffdb331b26fc1f5ba1))
* **cli:** handle trailing flags after positional arguments ([e8ea822](https://github.com/panbanda/omen/commit/e8ea8227b0492da91a1c64ce6d179141b24c3069))
* **cli:** handle trailing flags after positional arguments ([366523b](https://github.com/panbanda/omen/commit/366523b0fbab84660fb4b2c3c2ac555be22de892))
* **deadcode:** restructure JSON output to match pmat format ([6ca4568](https://github.com/panbanda/omen/commit/6ca4568480bcf6daedc2e7efd22ed499a3a64858))
* **deadcode:** restructure JSON output to match pmat format ([b4c68b3](https://github.com/panbanda/omen/commit/b4c68b38d9b33d22fcf15374dabf27caea21ab38))
* **defect:** align JSON output with pmat format ([2d7d417](https://github.com/panbanda/omen/commit/2d7d417992a928f498808f5da8b5fcf90a570d71))
* **defect:** align JSON output with pmat format ([85f5ba3](https://github.com/panbanda/omen/commit/85f5ba398c08b979744e53fa0311297e8eb5504d))
* **duplicates:** align JSON output with pmat format ([68a17d1](https://github.com/panbanda/omen/commit/68a17d1526f3c90c9fc7d5147ffa631becf5adb4))
* **duplicates:** align JSON output with pmat format ([7c7dc2c](https://github.com/panbanda/omen/commit/7c7dc2c7a94286abd154f0e8ff967bcf9c388da3))
* **duplicates:** fix race condition in identifier canonicalization ([3af00f1](https://github.com/panbanda/omen/commit/3af00f1186fa6307235e80fffd2d4fbb4c7b3166))
* **hotspot:** use geometric mean with CDF normalization for scoring ([594b6e9](https://github.com/panbanda/omen/commit/594b6e916f996b8901e755bc97dfe9134b3bdadd))
* **hotspot:** use geometric mean with CDF normalization for scoring ([06a53a5](https://github.com/panbanda/omen/commit/06a53a509f9c44952d2e26c1d855a40c7306a79f))
* **output:** enable toon format serialization for all model types ([1fda456](https://github.com/panbanda/omen/commit/1fda456b7722653866cbeac91eae3bfa8a696cf6))
* **output:** enable toon format serialization for all model types ([d39c952](https://github.com/panbanda/omen/commit/d39c952d98c322ba523541b7d7f941b3534d0eae))
* **readme:** correct badge URLs to panbanda/omen ([533626f](https://github.com/panbanda/omen/commit/533626f04e3fa8128c456084956835feba8fc72f))
* **readme:** correct badge URLs to panbanda/omen ([d8ea557](https://github.com/panbanda/omen/commit/d8ea5570afcce378906f72c58563ac501cd7aca3))
* **release:** configure GoReleaser to append to existing release ([5ff11cf](https://github.com/panbanda/omen/commit/5ff11cfc5a81ff6edcf0c75a1a3887e8436a3385))
* resolve security, performance, and correctness issues from code review ([cf1ff03](https://github.com/panbanda/omen/commit/cf1ff0366845b60f7906eb0ae3948d15a47e5330))
* **satd:** add files_with_satd to summary for pmat compatibility ([4321269](https://github.com/panbanda/omen/commit/432126944b35c552c55988136531fb125c623973))
* **satd:** add files_with_satd to summary for pmat compatibility ([4f2cd4f](https://github.com/panbanda/omen/commit/4f2cd4fb69f8206a115f38670c6f90b56639f26a))
* **tdg:** align JSON output with pmat reference implementation ([d640a07](https://github.com/panbanda/omen/commit/d640a0724ca8eece3cada537543a0d1d7cc1aa43))
* **tdg:** align JSON output with pmat reference implementation ([ae4ad5d](https://github.com/panbanda/omen/commit/ae4ad5d9971b212a4dd6fe539adba38193dce25c))
* trigger release ([4b99bd1](https://github.com/panbanda/omen/commit/4b99bd1f05a556b009e286a55812c12a2909e98b))


### Performance Improvements

* **analyzer:** move map allocations to package level ([f58b2d5](https://github.com/panbanda/omen/commit/f58b2d54a30e5f869a6db793a193180958780a18))
* **analyzer:** optimize context command for large codebases ([6437c83](https://github.com/panbanda/omen/commit/6437c83ba3fa46e50d1b89a5b1db56a561743519))
* **analyzer:** optimize context command for large codebases ([7d072ca](https://github.com/panbanda/omen/commit/7d072ca8064e138b24c7cb9f738669b066d1d2dd))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([00203e0](https://github.com/panbanda/omen/commit/00203e0dd18093f1691bbece4188644ea523e1d6))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([5e08d83](https://github.com/panbanda/omen/commit/5e08d83894066f0188776423049a7b44530f8209))
* **analyzer:** optimize performance and add PMAT compatibility ([38a4659](https://github.com/panbanda/omen/commit/38a46592dec0c7155946c651f530f1f42d76a032))
* **analyzer:** optimize performance and add PMAT compatibility ([4c77afd](https://github.com/panbanda/omen/commit/4c77afdb8451656997af8281022f9b17a9f248a7))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([786e5f5](https://github.com/panbanda/omen/commit/786e5f5bb022ca24a9cfdf149a68421735cc5f03))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([1d77a65](https://github.com/panbanda/omen/commit/1d77a65dd301e62d84bf1e4b2be5d16daad9046b))
* **analyzer:** use indexed lookup for function call matching ([0ea2be2](https://github.com/panbanda/omen/commit/0ea2be289fc300baab419b3ca2c35f1793985ce2))

## [3.0.1](https://github.com/panbanda/omen/compare/omen-v3.0.0...omen-v3.0.1) (2025-11-30)


### Bug Fixes

* **ci:** correct release-please output variable for root package ([a072ec4](https://github.com/panbanda/omen/commit/a072ec46b57d64ec4bde8782b3979207228f5755))
* **ci:** correct release-please output variable for root package ([da83f29](https://github.com/panbanda/omen/commit/da83f295775d3d274453a61c517e060dfa50dbe5))

## [3.0.0](https://github.com/panbanda/omen/compare/omen-v2.0.0...omen-v3.0.0) (2025-11-30)


### ⚠ BREAKING CHANGES

* **analyzer:** Halstead metrics removed from complexity analysis. Use cognitive complexity instead.

### Features

* **analyzer:** add research-backed analysis enhancements ([8795745](https://github.com/panbanda/omen/commit/879574544d2c767f491ec38eae8be21799f8ee04))
* **analyzer:** add research-backed analysis enhancements ([6dfcf29](https://github.com/panbanda/omen/commit/6dfcf294a91ab4ef2ad5a23135f341154d95adf7))


### Bug Fixes

* **analyzer:** address code review feedback ([6036114](https://github.com/panbanda/omen/commit/6036114821ae78d0822c5c5d48042f3c23455bd3))

## [2.0.0](https://github.com/panbanda/omen/compare/omen-v1.7.2...omen-v2.0.0) (2025-11-30)


### ⚠ BREAKING CHANGES

* **defect:** Risk levels changed from 4 to 3 (removed RiskCritical). Probability values now use sigmoid transformation producing different output values than previous linear calculation.

### Features

* **analyzer:** add advanced analysis capabilities ([b006d4c](https://github.com/panbanda/omen/commit/b006d4c6ae9d67a272a03956f8b5d4b34fab6244))
* **analyzer:** add advanced analysis capabilities ([78c2a62](https://github.com/panbanda/omen/commit/78c2a620d1d63c2f800cf980533cc5fadfc3fe8b))
* **analyzer:** add PMAT-compatible duplicate detection ([5003425](https://github.com/panbanda/omen/commit/500342590f5a6cf9ebf88d0006e06087167ed27b))
* **analyzer:** add PMAT-compatible duplicate detection ([af09a95](https://github.com/panbanda/omen/commit/af09a9578fdbc929d79f90d09bcd9cd93b01f5bd))
* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([6ee8f96](https://github.com/panbanda/omen/commit/6ee8f96ab766ff38b230ba95fe1e30b8b1d5eb5f))
* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([8df948e](https://github.com/panbanda/omen/commit/8df948e8eeba4fccae356a5abb32f1ee9063e36a))
* **churn:** add hotspot and stable file detection ([863a6ea](https://github.com/panbanda/omen/commit/863a6ea5950e2399ca69ec527ec2b31008434b68))
* **churn:** add hotspot and stable file detection ([efe13c4](https://github.com/panbanda/omen/commit/efe13c41ec8f754931a57114d214625afd379dc5))
* **ci:** add release-please for automated releases ([40754bd](https://github.com/panbanda/omen/commit/40754bde0af216ea4ea018fc646868562246efe1))
* **complexity:** add Halstead software science metrics ([797399c](https://github.com/panbanda/omen/commit/797399c21c4c723a818b5780fd8f72c5b2037f92))
* **complexity:** add Halstead software science metrics ([ca06165](https://github.com/panbanda/omen/commit/ca061652fba19d7ed8bc6ad8a94f9d73e5edac96))
* **complexity:** add pmat-compatible models and tests ([d980808](https://github.com/panbanda/omen/commit/d98080863e7b13881692680cd31c73aae27dd60f))
* **deadcode:** add call graph and BFS reachability analysis ([1cc52ad](https://github.com/panbanda/omen/commit/1cc52ad713f5a0b106dd2309659d7eeb0b5a0f84))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([c098ad8](https://github.com/panbanda/omen/commit/c098ad830548c43e0bcf87ebd7da53386086e919))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([ab49bfd](https://github.com/panbanda/omen/commit/ab49bfd5cadc36ecd94c38a02f62652c922f64bb))
* **defect:** implement PMAT-compatible defect prediction algorithm ([3a3530b](https://github.com/panbanda/omen/commit/3a3530bb790c2997e71d26f250c681bef80f6e43))
* **defect:** PMAT-compatible defect prediction algorithm ([f11337e](https://github.com/panbanda/omen/commit/f11337e8ec261d01a1c7ec1cfb4934cda09f9d73))
* **duplicates:** align duplicate detection with pmat implementation ([0ec0b0f](https://github.com/panbanda/omen/commit/0ec0b0fbb02c21876934886131a178117196e34c))
* **graph:** integrate gonum for graph algorithms ([1ed85d7](https://github.com/panbanda/omen/commit/1ed85d79f79dd016aaa726dbd60f0f87fc8d48a0))
* initial implementation of omen multi-language code analyzer ([832d2bc](https://github.com/panbanda/omen/commit/832d2bcbde956b59e108171bb78a712715cc320d))
* **mcp:** add MCP server for LLM tool integration ([518b378](https://github.com/panbanda/omen/commit/518b3780982949b6d5442239712089584762b62a))
* **mcp:** add MCP server for LLM tool integration ([52c2708](https://github.com/panbanda/omen/commit/52c27088a01eb4b5765e574e64491d1f2039bc80))
* **mcp:** add missing CLI parameters to tool inputs ([d6a9a3c](https://github.com/panbanda/omen/commit/d6a9a3cd29a3252b033a561a15ea9cd566b095da))
* **mcp:** add prompts and skills plugin ([0326af1](https://github.com/panbanda/omen/commit/0326af1da931c83db1fa9aa016051bc425a53d6a))
* **mcp:** add prompts and skills plugin ([bf12602](https://github.com/panbanda/omen/commit/bf12602a949db3e77eb9a51c0c55edd1241ca381))
* **satd:** add PMAT-compatible strict mode, test block tracking, and AST context ([68452db](https://github.com/panbanda/omen/commit/68452db332d8009b77cf0a80f977aace461cea9c))
* **satd:** add severity adjustment, context hash, and file exclusion ([9f4032e](https://github.com/panbanda/omen/commit/9f4032e1a7fd2b83768e5fec1bf7f5912845427a))
* **satd:** add severity adjustment, context hash, and file exclusion ([dddd1f3](https://github.com/panbanda/omen/commit/dddd1f3029d7ab5be7a003ac0e9f48ffb2e8a405))
* **tdg:** port PMAT scoring system with 0-100 scale ([8ce8c02](https://github.com/panbanda/omen/commit/8ce8c02776207a1b1dd8dea5795c64c0b9ed6533))
* **tdg:** port PMAT scoring system with 0-100 scale ([b4e2eb5](https://github.com/panbanda/omen/commit/b4e2eb5d4b539cc4938776a79354e8eeb4392739))
* **tdg:** update scale to 0-5 and add coupling/domain risk ([9d9f743](https://github.com/panbanda/omen/commit/9d9f743a860cb5ce6c060c2472ea3d3b471a9619))


### Bug Fixes

* added tip instead of bold ([c0efa24](https://github.com/panbanda/omen/commit/c0efa24ff00dcf54d45a04822addc2bac10891ac))
* address issues from comprehensive code review ([71ccb03](https://github.com/panbanda/omen/commit/71ccb034170f7a7acffd297e6e1ddfac9463c675))
* address issues from comprehensive code review ([d9ad7f7](https://github.com/panbanda/omen/commit/d9ad7f78657d5f9b9383e68056760b8e22e40e91))
* address issues from comprehensive code review ([944bb2a](https://github.com/panbanda/omen/commit/944bb2a4a27dcfe021123a895db9abde20b25a5c))
* address issues from comprehensive code review ([54c193d](https://github.com/panbanda/omen/commit/54c193df859e6088e67eb84a164cf1d6dd0e8ed0))
* address issues from comprehensive code review ([26d6878](https://github.com/panbanda/omen/commit/26d6878e0ff54046f3997b3200106f7ac0307e24))
* **churn:** align JSON output with pmat reference implementation ([7b80f50](https://github.com/panbanda/omen/commit/7b80f506f10e0af5afdb71dae1ad982121d42147))
* **churn:** align JSON output with pmat reference implementation ([0f75b8d](https://github.com/panbanda/omen/commit/0f75b8d93c7a10906ccf2d9940ba6085b8ab0b9d))
* **ci:** add golangci-lint config and fix test data races ([cd1c3b7](https://github.com/panbanda/omen/commit/cd1c3b7d15adbae085ea93e7547f222495498818))
* **ci:** checkout release tag for GoReleaser ([4dadbe3](https://github.com/panbanda/omen/commit/4dadbe3981671dbd0a40f2f9b201538a271e01df))
* **ci:** replace goreleaser homebrew with manual formula generation ([b911b13](https://github.com/panbanda/omen/commit/b911b13b57a472e67a5cb0b3f8686ce5b5f30509))
* **ci:** resolve workflow failures ([e7b384a](https://github.com/panbanda/omen/commit/e7b384ae563744754eb43824cd8e71f4950fe705))
* **ci:** simplify to stable Go on Linux and macOS only ([5cb11f5](https://github.com/panbanda/omen/commit/5cb11f53c9e73286dd4b7f7211b053ec5c659697))
* **ci:** use --single-target with per-arch matrix jobs ([0394e6c](https://github.com/panbanda/omen/commit/0394e6c60c7519a5869ec3cca1826b0b2541ac4c))
* **ci:** use builds.skip with Runtime.Goos template ([44538de](https://github.com/panbanda/omen/commit/44538de5e712efcf493ad43f2367b6c44e5f0c0a))
* **ci:** use Go 1.25 across workflow and go.mod ([b3ee14e](https://github.com/panbanda/omen/commit/b3ee14e624d05f0681e5467dcf100613e4ada26a))
* **ci:** use macos-15-intel instead of macos-15-large ([a65dd86](https://github.com/panbanda/omen/commit/a65dd86d2bad265e2f0e5a21b46b1cf94068f75e))
* **ci:** use matrix builds for CGO cross-compilation ([fae3508](https://github.com/panbanda/omen/commit/fae350885da274bc6de57ef68542e37377cc081a))
* **ci:** use matrix builds for CGO cross-compilation ([909af82](https://github.com/panbanda/omen/commit/909af82b3a763d580d6fac757e81f8a227d0ceb7))
* **ci:** use per-target builds with skip conditions ([29c617f](https://github.com/panbanda/omen/commit/29c617f40fc5a78b03980bde621f30c1d5fe3500))
* **ci:** use per-target checksum filenames ([35428d0](https://github.com/panbanda/omen/commit/35428d0eb2f214534983db2275062edb5b2ed08a))
* **ci:** use Runtime.Goos for build filtering ([8c52192](https://github.com/panbanda/omen/commit/8c521924beef9f868b2d0c77d18b6b18260df8a6))
* **cli:** handle trailing flags after positional arguments ([e8ea822](https://github.com/panbanda/omen/commit/e8ea8227b0492da91a1c64ce6d179141b24c3069))
* **cli:** handle trailing flags after positional arguments ([366523b](https://github.com/panbanda/omen/commit/366523b0fbab84660fb4b2c3c2ac555be22de892))
* **deadcode:** restructure JSON output to match pmat format ([6ca4568](https://github.com/panbanda/omen/commit/6ca4568480bcf6daedc2e7efd22ed499a3a64858))
* **deadcode:** restructure JSON output to match pmat format ([b4c68b3](https://github.com/panbanda/omen/commit/b4c68b38d9b33d22fcf15374dabf27caea21ab38))
* **defect:** align JSON output with pmat format ([2d7d417](https://github.com/panbanda/omen/commit/2d7d417992a928f498808f5da8b5fcf90a570d71))
* **defect:** align JSON output with pmat format ([85f5ba3](https://github.com/panbanda/omen/commit/85f5ba398c08b979744e53fa0311297e8eb5504d))
* **duplicates:** align JSON output with pmat format ([68a17d1](https://github.com/panbanda/omen/commit/68a17d1526f3c90c9fc7d5147ffa631becf5adb4))
* **duplicates:** align JSON output with pmat format ([7c7dc2c](https://github.com/panbanda/omen/commit/7c7dc2c7a94286abd154f0e8ff967bcf9c388da3))
* **duplicates:** fix race condition in identifier canonicalization ([3af00f1](https://github.com/panbanda/omen/commit/3af00f1186fa6307235e80fffd2d4fbb4c7b3166))
* **hotspot:** use geometric mean with CDF normalization for scoring ([594b6e9](https://github.com/panbanda/omen/commit/594b6e916f996b8901e755bc97dfe9134b3bdadd))
* **hotspot:** use geometric mean with CDF normalization for scoring ([06a53a5](https://github.com/panbanda/omen/commit/06a53a509f9c44952d2e26c1d855a40c7306a79f))
* **output:** enable toon format serialization for all model types ([1fda456](https://github.com/panbanda/omen/commit/1fda456b7722653866cbeac91eae3bfa8a696cf6))
* **output:** enable toon format serialization for all model types ([d39c952](https://github.com/panbanda/omen/commit/d39c952d98c322ba523541b7d7f941b3534d0eae))
* **readme:** correct badge URLs to panbanda/omen ([533626f](https://github.com/panbanda/omen/commit/533626f04e3fa8128c456084956835feba8fc72f))
* **readme:** correct badge URLs to panbanda/omen ([d8ea557](https://github.com/panbanda/omen/commit/d8ea5570afcce378906f72c58563ac501cd7aca3))
* **release:** configure GoReleaser to append to existing release ([5ff11cf](https://github.com/panbanda/omen/commit/5ff11cfc5a81ff6edcf0c75a1a3887e8436a3385))
* resolve security, performance, and correctness issues from code review ([cf1ff03](https://github.com/panbanda/omen/commit/cf1ff0366845b60f7906eb0ae3948d15a47e5330))
* **satd:** add files_with_satd to summary for pmat compatibility ([4321269](https://github.com/panbanda/omen/commit/432126944b35c552c55988136531fb125c623973))
* **satd:** add files_with_satd to summary for pmat compatibility ([4f2cd4f](https://github.com/panbanda/omen/commit/4f2cd4fb69f8206a115f38670c6f90b56639f26a))
* **tdg:** align JSON output with pmat reference implementation ([d640a07](https://github.com/panbanda/omen/commit/d640a0724ca8eece3cada537543a0d1d7cc1aa43))
* **tdg:** align JSON output with pmat reference implementation ([ae4ad5d](https://github.com/panbanda/omen/commit/ae4ad5d9971b212a4dd6fe539adba38193dce25c))
* trigger release ([4b99bd1](https://github.com/panbanda/omen/commit/4b99bd1f05a556b009e286a55812c12a2909e98b))


### Performance Improvements

* **analyzer:** move map allocations to package level ([f58b2d5](https://github.com/panbanda/omen/commit/f58b2d54a30e5f869a6db793a193180958780a18))
* **analyzer:** optimize context command for large codebases ([6437c83](https://github.com/panbanda/omen/commit/6437c83ba3fa46e50d1b89a5b1db56a561743519))
* **analyzer:** optimize context command for large codebases ([7d072ca](https://github.com/panbanda/omen/commit/7d072ca8064e138b24c7cb9f738669b066d1d2dd))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([00203e0](https://github.com/panbanda/omen/commit/00203e0dd18093f1691bbece4188644ea523e1d6))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([5e08d83](https://github.com/panbanda/omen/commit/5e08d83894066f0188776423049a7b44530f8209))
* **analyzer:** optimize performance and add PMAT compatibility ([38a4659](https://github.com/panbanda/omen/commit/38a46592dec0c7155946c651f530f1f42d76a032))
* **analyzer:** optimize performance and add PMAT compatibility ([4c77afd](https://github.com/panbanda/omen/commit/4c77afdb8451656997af8281022f9b17a9f248a7))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([786e5f5](https://github.com/panbanda/omen/commit/786e5f5bb022ca24a9cfdf149a68421735cc5f03))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([1d77a65](https://github.com/panbanda/omen/commit/1d77a65dd301e62d84bf1e4b2be5d16daad9046b))
* **analyzer:** use indexed lookup for function call matching ([0ea2be2](https://github.com/panbanda/omen/commit/0ea2be289fc300baab419b3ca2c35f1793985ce2))

## [1.7.2](https://github.com/panbanda/omen/compare/v1.7.1...v1.7.2) (2025-11-30)


### Bug Fixes

* **hotspot:** use geometric mean with CDF normalization for scoring ([594b6e9](https://github.com/panbanda/omen/commit/594b6e916f996b8901e755bc97dfe9134b3bdadd))
* **hotspot:** use geometric mean with CDF normalization for scoring ([06a53a5](https://github.com/panbanda/omen/commit/06a53a509f9c44952d2e26c1d855a40c7306a79f))

## [1.7.1](https://github.com/panbanda/omen/compare/v1.7.0...v1.7.1) (2025-11-29)


### Bug Fixes

* added tip instead of bold ([c0efa24](https://github.com/panbanda/omen/commit/c0efa24ff00dcf54d45a04822addc2bac10891ac))
* address issues from comprehensive code review ([71ccb03](https://github.com/panbanda/omen/commit/71ccb034170f7a7acffd297e6e1ddfac9463c675))
* address issues from comprehensive code review ([d9ad7f7](https://github.com/panbanda/omen/commit/d9ad7f78657d5f9b9383e68056760b8e22e40e91))
* address issues from comprehensive code review ([944bb2a](https://github.com/panbanda/omen/commit/944bb2a4a27dcfe021123a895db9abde20b25a5c))
* address issues from comprehensive code review ([54c193d](https://github.com/panbanda/omen/commit/54c193df859e6088e67eb84a164cf1d6dd0e8ed0))
* address issues from comprehensive code review ([26d6878](https://github.com/panbanda/omen/commit/26d6878e0ff54046f3997b3200106f7ac0307e24))
* resolve security, performance, and correctness issues from code review ([cf1ff03](https://github.com/panbanda/omen/commit/cf1ff0366845b60f7906eb0ae3948d15a47e5330))

## [1.7.0](https://github.com/panbanda/omen/compare/v1.6.0...v1.7.0) (2025-11-29)


### Features

* **mcp:** add MCP server for LLM tool integration ([518b378](https://github.com/panbanda/omen/commit/518b3780982949b6d5442239712089584762b62a))
* **mcp:** add MCP server for LLM tool integration ([52c2708](https://github.com/panbanda/omen/commit/52c27088a01eb4b5765e574e64491d1f2039bc80))
* **mcp:** add missing CLI parameters to tool inputs ([d6a9a3c](https://github.com/panbanda/omen/commit/d6a9a3cd29a3252b033a561a15ea9cd566b095da))


### Performance Improvements

* **analyzer:** optimize context command for large codebases ([6437c83](https://github.com/panbanda/omen/commit/6437c83ba3fa46e50d1b89a5b1db56a561743519))
* **analyzer:** optimize context command for large codebases ([7d072ca](https://github.com/panbanda/omen/commit/7d072ca8064e138b24c7cb9f738669b066d1d2dd))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([786e5f5](https://github.com/panbanda/omen/commit/786e5f5bb022ca24a9cfdf149a68421735cc5f03))
* **analyzer:** replace xxhash with allocation-free hashing in duplicates ([1d77a65](https://github.com/panbanda/omen/commit/1d77a65dd301e62d84bf1e4b2be5d16daad9046b))
* **analyzer:** use indexed lookup for function call matching ([0ea2be2](https://github.com/panbanda/omen/commit/0ea2be289fc300baab419b3ca2c35f1793985ce2))

## [1.6.0](https://github.com/panbanda/omen/compare/v1.5.3...v1.6.0) (2025-11-29)


### Features

* **analyzer:** add advanced analysis capabilities ([b006d4c](https://github.com/panbanda/omen/commit/b006d4c6ae9d67a272a03956f8b5d4b34fab6244))
* **analyzer:** add advanced analysis capabilities ([78c2a62](https://github.com/panbanda/omen/commit/78c2a620d1d63c2f800cf980533cc5fadfc3fe8b))


### Bug Fixes

* **output:** enable toon format serialization for all model types ([1fda456](https://github.com/panbanda/omen/commit/1fda456b7722653866cbeac91eae3bfa8a696cf6))
* **output:** enable toon format serialization for all model types ([d39c952](https://github.com/panbanda/omen/commit/d39c952d98c322ba523541b7d7f941b3534d0eae))


### Performance Improvements

* **analyzer:** move map allocations to package level ([f58b2d5](https://github.com/panbanda/omen/commit/f58b2d54a30e5f869a6db793a193180958780a18))

## [1.5.3](https://github.com/panbanda/omen/compare/v1.5.2...v1.5.3) (2025-11-29)


### Performance Improvements

* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([00203e0](https://github.com/panbanda/omen/commit/00203e0dd18093f1691bbece4188644ea523e1d6))
* **analyzer:** optimize dead code analyzer with single-pass AST traversal ([5e08d83](https://github.com/panbanda/omen/commit/5e08d83894066f0188776423049a7b44530f8209))

## [1.5.2](https://github.com/panbanda/omen/compare/v1.5.1...v1.5.2) (2025-11-29)


### Bug Fixes

* **cli:** handle trailing flags after positional arguments ([e8ea822](https://github.com/panbanda/omen/commit/e8ea8227b0492da91a1c64ce6d179141b24c3069))
* **cli:** handle trailing flags after positional arguments ([366523b](https://github.com/panbanda/omen/commit/366523b0fbab84660fb4b2c3c2ac555be22de892))

## [1.5.1](https://github.com/panbanda/omen/compare/v1.5.0...v1.5.1) (2025-11-29)


### Bug Fixes

* **churn:** align JSON output with pmat reference implementation ([7b80f50](https://github.com/panbanda/omen/commit/7b80f506f10e0af5afdb71dae1ad982121d42147))
* **churn:** align JSON output with pmat reference implementation ([0f75b8d](https://github.com/panbanda/omen/commit/0f75b8d93c7a10906ccf2d9940ba6085b8ab0b9d))
* **deadcode:** restructure JSON output to match pmat format ([6ca4568](https://github.com/panbanda/omen/commit/6ca4568480bcf6daedc2e7efd22ed499a3a64858))
* **deadcode:** restructure JSON output to match pmat format ([b4c68b3](https://github.com/panbanda/omen/commit/b4c68b38d9b33d22fcf15374dabf27caea21ab38))
* **defect:** align JSON output with pmat format ([2d7d417](https://github.com/panbanda/omen/commit/2d7d417992a928f498808f5da8b5fcf90a570d71))
* **defect:** align JSON output with pmat format ([85f5ba3](https://github.com/panbanda/omen/commit/85f5ba398c08b979744e53fa0311297e8eb5504d))
* **duplicates:** align JSON output with pmat format ([68a17d1](https://github.com/panbanda/omen/commit/68a17d1526f3c90c9fc7d5147ffa631becf5adb4))
* **duplicates:** align JSON output with pmat format ([7c7dc2c](https://github.com/panbanda/omen/commit/7c7dc2c7a94286abd154f0e8ff967bcf9c388da3))
* **duplicates:** fix race condition in identifier canonicalization ([3af00f1](https://github.com/panbanda/omen/commit/3af00f1186fa6307235e80fffd2d4fbb4c7b3166))
* **satd:** add files_with_satd to summary for pmat compatibility ([4321269](https://github.com/panbanda/omen/commit/432126944b35c552c55988136531fb125c623973))
* **satd:** add files_with_satd to summary for pmat compatibility ([4f2cd4f](https://github.com/panbanda/omen/commit/4f2cd4fb69f8206a115f38670c6f90b56639f26a))
* **tdg:** align JSON output with pmat reference implementation ([d640a07](https://github.com/panbanda/omen/commit/d640a0724ca8eece3cada537543a0d1d7cc1aa43))
* **tdg:** align JSON output with pmat reference implementation ([ae4ad5d](https://github.com/panbanda/omen/commit/ae4ad5d9971b212a4dd6fe539adba38193dce25c))


### Performance Improvements

* **analyzer:** optimize performance and add PMAT compatibility ([38a4659](https://github.com/panbanda/omen/commit/38a46592dec0c7155946c651f530f1f42d76a032))
* **analyzer:** optimize performance and add PMAT compatibility ([4c77afd](https://github.com/panbanda/omen/commit/4c77afdb8451656997af8281022f9b17a9f248a7))

## [1.5.0](https://github.com/panbanda/omen/compare/v1.4.0...v1.5.0) (2025-11-27)


### Features

* **analyzer:** add PMAT-compatible duplicate detection ([5003425](https://github.com/panbanda/omen/commit/500342590f5a6cf9ebf88d0006e06087167ed27b))
* **defect:** PMAT-compatible defect prediction algorithm ([f11337e](https://github.com/panbanda/omen/commit/f11337e8ec261d01a1c7ec1cfb4934cda09f9d73))
* **duplicates:** align duplicate detection with pmat implementation ([0ec0b0f](https://github.com/panbanda/omen/commit/0ec0b0fbb02c21876934886131a178117196e34c))
* **tdg:** port PMAT scoring system with 0-100 scale ([8ce8c02](https://github.com/panbanda/omen/commit/8ce8c02776207a1b1dd8dea5795c64c0b9ed6533))
* **tdg:** port PMAT scoring system with 0-100 scale ([b4e2eb5](https://github.com/panbanda/omen/commit/b4e2eb5d4b539cc4938776a79354e8eeb4392739))

## [1.4.0](https://github.com/panbanda/omen/compare/v1.3.0...v1.4.0) (2025-11-27)


### Features

* **analyzer:** add Tarjan SCC cycle detection and enhanced Mermaid output ([6ee8f96](https://github.com/panbanda/omen/commit/6ee8f96ab766ff38b230ba95fe1e30b8b1d5eb5f))
* **graph:** integrate gonum for graph algorithms ([1ed85d7](https://github.com/panbanda/omen/commit/1ed85d79f79dd016aaa726dbd60f0f87fc8d48a0))

## [1.3.0](https://github.com/panbanda/omen/compare/v1.2.0...v1.3.0) (2025-11-27)


### Features

* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([c098ad8](https://github.com/panbanda/omen/commit/c098ad830548c43e0bcf87ebd7da53386086e919))
* **deadcode:** port PMAT architecture with Roaring bitmaps and VTable resolution ([ab49bfd](https://github.com/panbanda/omen/commit/ab49bfd5cadc36ecd94c38a02f62652c922f64bb))

## [1.2.0](https://github.com/panbanda/omen/compare/v1.1.0...v1.2.0) (2025-11-27)


### Features

* **complexity:** add Halstead software science metrics ([797399c](https://github.com/panbanda/omen/commit/797399c21c4c723a818b5780fd8f72c5b2037f92))
* **complexity:** add pmat-compatible models and tests ([d980808](https://github.com/panbanda/omen/commit/d98080863e7b13881692680cd31c73aae27dd60f))
* **satd:** add PMAT-compatible strict mode, test block tracking, and AST context ([68452db](https://github.com/panbanda/omen/commit/68452db332d8009b77cf0a80f977aace461cea9c))
* **satd:** add severity adjustment, context hash, and file exclusion ([9f4032e](https://github.com/panbanda/omen/commit/9f4032e1a7fd2b83768e5fec1bf7f5912845427a))

## [1.1.0](https://github.com/panbanda/omen/compare/v1.0.8...v1.1.0) (2025-11-26)


### Features

* **churn:** add hotspot and stable file detection ([863a6ea](https://github.com/panbanda/omen/commit/863a6ea5950e2399ca69ec527ec2b31008434b68))
* **churn:** add hotspot and stable file detection ([efe13c4](https://github.com/panbanda/omen/commit/efe13c41ec8f754931a57114d214625afd379dc5))

## [1.0.8](https://github.com/panbanda/omen/compare/v1.0.7...v1.0.8) (2025-11-26)


### Bug Fixes

* **ci:** use macos-15-intel instead of macos-15-large ([a65dd86](https://github.com/panbanda/omen/commit/a65dd86d2bad265e2f0e5a21b46b1cf94068f75e))

## [1.0.7](https://github.com/panbanda/omen/compare/v1.0.6...v1.0.7) (2025-11-26)


### Bug Fixes

* **ci:** replace goreleaser homebrew with manual formula generation ([b911b13](https://github.com/panbanda/omen/commit/b911b13b57a472e67a5cb0b3f8686ce5b5f30509))

## [1.0.6](https://github.com/panbanda/omen/compare/v1.0.5...v1.0.6) (2025-11-26)


### Bug Fixes

* trigger release ([4b99bd1](https://github.com/panbanda/omen/commit/4b99bd1f05a556b009e286a55812c12a2909e98b))

## [1.0.5](https://github.com/panbanda/omen/compare/v1.0.4...v1.0.5) (2025-11-26)


### Bug Fixes

* **ci:** use per-target checksum filenames ([35428d0](https://github.com/panbanda/omen/commit/35428d0eb2f214534983db2275062edb5b2ed08a))

## [1.0.4](https://github.com/panbanda/omen/compare/v1.0.3...v1.0.4) (2025-11-26)


### Bug Fixes

* **ci:** use per-target builds with skip conditions ([29c617f](https://github.com/panbanda/omen/commit/29c617f40fc5a78b03980bde621f30c1d5fe3500))

## [1.0.3](https://github.com/panbanda/omen/compare/v1.0.2...v1.0.3) (2025-11-26)


### Bug Fixes

* **ci:** use --single-target with per-arch matrix jobs ([0394e6c](https://github.com/panbanda/omen/commit/0394e6c60c7519a5869ec3cca1826b0b2541ac4c))

## [1.0.2](https://github.com/panbanda/omen/compare/v1.0.1...v1.0.2) (2025-11-26)


### Bug Fixes

* **ci:** use builds.skip with Runtime.Goos template ([44538de](https://github.com/panbanda/omen/commit/44538de5e712efcf493ad43f2367b6c44e5f0c0a))
* **ci:** use Runtime.Goos for build filtering ([8c52192](https://github.com/panbanda/omen/commit/8c521924beef9f868b2d0c77d18b6b18260df8a6))

## [1.0.1](https://github.com/panbanda/omen/compare/v1.0.0...v1.0.1) (2025-11-26)


### Bug Fixes

* **ci:** use matrix builds for CGO cross-compilation ([fae3508](https://github.com/panbanda/omen/commit/fae350885da274bc6de57ef68542e37377cc081a))
* **ci:** use matrix builds for CGO cross-compilation ([909af82](https://github.com/panbanda/omen/commit/909af82b3a763d580d6fac757e81f8a227d0ceb7))

## 1.0.0 (2025-11-26)


### Features

* **ci:** add release-please for automated releases ([40754bd](https://github.com/panbanda/omen/commit/40754bde0af216ea4ea018fc646868562246efe1))
* initial implementation of omen multi-language code analyzer ([832d2bc](https://github.com/panbanda/omen/commit/832d2bcbde956b59e108171bb78a712715cc320d))


### Bug Fixes

* **ci:** add golangci-lint config and fix test data races ([cd1c3b7](https://github.com/panbanda/omen/commit/cd1c3b7d15adbae085ea93e7547f222495498818))
* **ci:** checkout release tag for GoReleaser ([4dadbe3](https://github.com/panbanda/omen/commit/4dadbe3981671dbd0a40f2f9b201538a271e01df))
* **ci:** resolve workflow failures ([e7b384a](https://github.com/panbanda/omen/commit/e7b384ae563744754eb43824cd8e71f4950fe705))
* **ci:** simplify to stable Go on Linux and macOS only ([5cb11f5](https://github.com/panbanda/omen/commit/5cb11f53c9e73286dd4b7f7211b053ec5c659697))
* **ci:** use Go 1.25 across workflow and go.mod ([b3ee14e](https://github.com/panbanda/omen/commit/b3ee14e624d05f0681e5467dcf100613e4ada26a))
* **readme:** correct badge URLs to panbanda/omen ([533626f](https://github.com/panbanda/omen/commit/533626f04e3fa8128c456084956835feba8fc72f))
* **readme:** correct badge URLs to panbanda/omen ([d8ea557](https://github.com/panbanda/omen/commit/d8ea5570afcce378906f72c58563ac501cd7aca3))
* **release:** configure GoReleaser to append to existing release ([5ff11cf](https://github.com/panbanda/omen/commit/5ff11cfc5a81ff6edcf0c75a1a3887e8436a3385))

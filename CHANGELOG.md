# Changelog

## [0.22.0](https://github.com/vicanso/zedis/compare/v0.21.0..v0.22.0) - 2026-12-31

### ⛰️  Features

- *(bridge,web)* Support Sentinel administration in web build - ([0598256](https://github.com/vicanso/zedis/commit/059825603c64ebe721a3e950fc2d6240e2f362d8))
- *(codec,editor)* Support write-back for reversible compression and base64 wrappers - ([c85d230](https://github.com/vicanso/zedis/commit/c85d2302d76012060f225b2595b514d8d09f3c49))
- *(connection)* Support multi-hop SSH ProxyJump chains up to 4 hops - ([0fc5112](https://github.com/vicanso/zedis/commit/0fc51121573df41f79000d88cc80b7f5b4307e41))
- *(connection)* Preserve hash field TTLs during cross-server logical copy - ([9010cee](https://github.com/vicanso/zedis/commit/9010cee8602896b14729944efed27e5b2544099b))
- *(connection)* Use SET IFDEQ digest CAS baseline for large strings - ([1f2cf76](https://github.com/vicanso/zedis/commit/1f2cf76f7e944d950c9872436ed87496b84a4e72))
- *(connection)* Use Redis 8.4 DIGEST for fast string compare and copy verification - ([c28d6e0](https://github.com/vicanso/zedis/commit/c28d6e0997578157e5c81a296c049390677620fe))
- *(connection,editor)* Guard open string key deletion with DELEX IFDEQ - ([9b0c7e6](https://github.com/vicanso/zedis/commit/9b0c7e6c261edb6d7131178a7bf903db68d34b60))
- *(connection,stream)* Support XDELEX reference policy when deleting stream entries - ([b5bf5e7](https://github.com/vicanso/zedis/commit/b5bf5e7c5ba06ae38525db0652742c53de3c4bee))
- *(i18n)* Add Traditional Chinese (zh-TW) and Korean (ko) locales - ([4cbc2f5](https://github.com/vicanso/zedis/commit/4cbc2f51d55ca6cf8fe7bea1b7c8cec53653a70a))
- *(transfer,web)* Support binary .zedis-dump import and export in web build - ([5944229](https://github.com/vicanso/zedis/commit/59442296857a1f02895c8c1683afa907dd5d08e2))
- *(views)* Support decoded wrapper and script write-back on collection elements - ([40e92c3](https://github.com/vicanso/zedis/commit/40e92c333a323648f9f2fc0cca0622cbf76bc43a))
- *(web,bridge)* Add fingerprinted asset manifest pipeline and streaming wasm load progress - ([926c717](https://github.com/vicanso/zedis/commit/926c717a707373267f9ee0716c74e8da3a72d70a))

### 🐛 Bug Fixes

- *(db)* Serialize rule-index reloads and mutations against stale snapshots - ([4f070d0](https://github.com/vicanso/zedis/commit/4f070d0feec92dbfeb8706cfcd1da266206dbed2))
- *(docker,web)* Avoid /src path collision in wasm leak gate and remap target dirs - ([68a9c09](https://github.com/vicanso/zedis/commit/68a9c09fa399c93bbe73979b492618c6223f4788))
- *(i18n)* Polish Chinese translations and unify quote style - ([2a6f46a](https://github.com/vicanso/zedis/commit/2a6f46a7cd569583f67a03f249640691d7e05ec6))
- *(ui)* Adopt Empty states across dialogs and views and show key-tree delete on active rows - ([ce4db30](https://github.com/vicanso/zedis/commit/ce4db30044b99c5c7a40e85c9b2ae28176dcac8d))
- *(ui,ssh)* Wrap entry binary hint, coalesce host-key prompts, and add a11y roles - ([87ff3e5](https://github.com/vicanso/zedis/commit/87ff3e5bdd9bc0b70684ef4fd6a4c920f141fb30))

### 🚜 Refactor

- *(root)* Extract housekeeping, diagnostics, and sidebar actions from root shell - ([d630508](https://github.com/vicanso/zedis/commit/d630508f8e6903ff0b0da46661173a240d31933d))
- *(states)* Split server value module into focused submodules - ([d2932e9](https://github.com/vicanso/zedis/commit/d2932e9ce621382c8c22e0abf5f8eb80d6379335))
- *(tests)* Extract inline test modules from oversized files - ([8afefde](https://github.com/vicanso/zedis/commit/8afefdefbd2e9e7b59b2ede920810c6ed07bf61e))
- *(views)* Split kv_table entry_panel into form and detail submodules - ([bff2ebe](https://github.com/vicanso/zedis/commit/bff2ebef257d25e85e71fd3377417cfe41f50162))
- *(views,states)* Decompose oversized functions into focused helpers - ([821f4e8](https://github.com/vicanso/zedis/commit/821f4e8755fb579b8b46efc13fc1991a48a298d9))
- Split remaining large modules into focused submodules - ([09ae276](https://github.com/vicanso/zedis/commit/09ae276d923119764e8dd791b272719676d77290))

### 📚 Documentation

- *(agents)* Add gap closure plan for write-back, new commands, ssh chains, locales, web and splits - ([a7ad69d](https://github.com/vicanso/zedis/commit/a7ad69d464cc67769de1d50fd1ec88107ebc94ea))

### 🎨 Styling

- *(ui)* Refine update popover action buttons and hierarchy - ([5c2e119](https://github.com/vicanso/zedis/commit/5c2e119cbf47397ee2aac5931dd18693a9f82acf))

### ⚙️ Miscellaneous Tasks

- *(docs,tests)* Clean up stale docs and extend command-gate scanning - ([bae5659](https://github.com/vicanso/zedis/commit/bae5659abd0b57589ab7890ac720ca78945786eb))
- *(lint)* Run msrv check on ubuntu-22.04 and cancel superseded runs - ([5949ac1](https://github.com/vicanso/zedis/commit/5949ac1a63ba574a3c86831eb17973c4d4a5b1ab))
- *(publish)* Use built-in github.token and fail fast on release API errors - ([6bd4d4a](https://github.com/vicanso/zedis/commit/6bd4d4aba42ab98a4ca0e4dc443902e22d7286f1))

## [0.21.0](https://github.com/vicanso/zedis/compare/v0.20.1..v0.21.0) - 2026-12-27

### ⛰️  Features

- *(alerts,tray)* Add alert webhook delivery and system tray alert indicator - ([1d1f99c](https://github.com/vicanso/zedis/commit/1d1f99c3ec9498dadac9c9072476ba99aef6a677))
- *(codec)* Add pure-Rust Hessian2 decoder with safe auto-detection - ([f740854](https://github.com/vicanso/zedis/commit/f74085450975babc014c4dc41cdd15388b77310c))
- *(editor,db)* Persist key-pattern view-as format bindings - ([734e655](https://github.com/vicanso/zedis/commit/734e655287d94b825511b6b4e59933fbeb3c9b39))
- *(redis)* Support Redis 8.4-8.8 features, bump deps, and surface connect DENIED errors - ([295b4e6](https://github.com/vicanso/zedis/commit/295b4e6b6c7eb90e7c1f1658aa0597a69a810dcb))
- *(ui)* Use single-row Select dropdown for add-key category picker - ([6385f5d](https://github.com/vicanso/zedis/commit/6385f5d0e335eb62695e45985de7419f9cbbb971))
- Optimize cluster/bridge batching and key-tree state, sync alert rules and MCP previews, and polish forms, cards, and navigation - ([b32653a](https://github.com/vicanso/zedis/commit/b32653ad7453f7aefe9cea9b32f80b29e354d6ef))

### 🐛 Bug Fixes

- *(alerts)* Hide desktop-only alert webhook configuration in browser builds - ([0a15527](https://github.com/vicanso/zedis/commit/0a155274cd510b314f00dfcef16473579b46e862))
- *(alerts)* Drain full HTTP request in webhook test servers to avoid Windows TCP RST - ([56a349a](https://github.com/vicanso/zedis/commit/56a349a420fc7ca25ee7c3eb6028c73b0c7ffb52))
- *(bridge)* Purge deleted account rows on handover error, chunk audit pruning, and reset group sort_order - ([b8de08f](https://github.com/vicanso/zedis/commit/b8de08ff7635e0a8bad9129fb1d6d08bd4244fec))
- *(bridge)* Run page_data local row test cross-platform to fix windows lint - ([7dcc2f3](https://github.com/vicanso/zedis/commit/7dcc2f337beb82d1595fa819eb4843427550c415))
- *(bridge,connection)* Fix inspect_key partial flag and exact-boundary stream sampling - ([ab54e56](https://github.com/vicanso/zedis/commit/ab54e56837d77bf1c0c9b472f4d17b09eba6de49))
- *(codec)* Preserve wrapped protobuf previews, scalar json flags, and multi-member gzip - ([3c61843](https://github.com/vicanso/zedis/commit/3c61843b8316bb9bd643912d6b037adb69c28245))
- *(collection)* Fix filtered stream auto-paging, hash expiring filter, zset offset, and offline loading state - ([7b037db](https://github.com/vicanso/zedis/commit/7b037dbefae65103c1b5929d2901cd0fe8fb26bc))
- *(editor)* Update edited ViewAsRule in place and expose per-server rule deletion - ([3f08bcf](https://github.com/vicanso/zedis/commit/3f08bcfad45a002267fd5662aabca631231ec3af))
- *(editor)* Restrict persisted ViewAsRule bindings to full String keys and preserve unsaved drafts - ([0c9dfe0](https://github.com/vicanso/zedis/commit/0c9dfe025525e2810238c365e8df6023da16e20d))
- *(key-tree)* Isolate folder scan state from root scan and preserve prefix folders on refresh - ([9b90453](https://github.com/vicanso/zedis/commit/9b904537877cc55a56d5cce1c76c58b0ff1eb4b3))
- *(key-tree)* Expose load-more action when filtered root scan pauses with zero matches - ([240e62e](https://github.com/vicanso/zedis/commit/240e62e5753f35103a0e4a1213c38ea7ef40fdf5))
- *(kv-table)* Keep entry panel open when row update validation fails - ([8072797](https://github.com/vicanso/zedis/commit/8072797067dd3e88748d4e233286204cc94f8f1d))
- *(release)* Point git-cliff issue links to zedis repo and recover wrapped commit headers - ([b10f1c2](https://github.com/vicanso/zedis/commit/b10f1c287acabac247b72b40e75346fa49222c27))
- *(timeseries)* Gate NaN samples on Redis 8.6 floor and add inline dialog validation - ([159b0c5](https://github.com/vicanso/zedis/commit/159b0c52bf06a6654cd21aa7bddcc9d1e27176bb))
- *(transfer)* Support lossless export file resume, advance finished pattern cursors, and avoid double serialization - ([77ed8a1](https://github.com/vicanso/zedis/commit/77ed8a17788d1017ddaf7465b6334c22025cc9b2))
- *(tray)* Focus existing alerting tab and database when opening server alerts - ([60ee07b](https://github.com/vicanso/zedis/commit/60ee07ba8761ac4db8297af0735bd0b814b5fa8c))
- *(ui)* Preserve keyboard focus on section nav buttons and localize memory report heat - ([28458ed](https://github.com/vicanso/zedis/commit/28458ed86a37d99c98048516304593a80af19aef))
- *(ui)* Expose form validation alert errors to accessibility tree ([#312](https://github.com/vicanso/zedis/issues/312)) - ([565ff13](https://github.com/vicanso/zedis/commit/565ff13b8bfd952a52273e4dd40dc9fe6580d4fa))
- *(web)* Recover deferred session restore after initial fetch retry and pre-load navigation - ([f88ee4c](https://github.com/vicanso/zedis/commit/f88ee4c1fabe1bedfd9840a532b07dae91b08178))

### 🚜 Refactor

- *(bridge)* Lift store invariants into deep domain modules - ([a56f924](https://github.com/vicanso/zedis/commit/a56f9245b149fb06df6ca8ddbba8c88ec80ffd38))
- *(codec,preview)* Unify decode pipeline and bounded key sampling - ([f9f2cc8](https://github.com/vicanso/zedis/commit/f9f2cc870742e3b658e39e8ca75187936914469f))
- *(connection)* Share bridge wire contracts and add RespCarrier state tests - ([36baeca](https://github.com/vicanso/zedis/commit/36baeca12594446b5616b844ab22f1cb7b8deb6b))
- *(key-tree)* Encapsulate KeyScan state machine and reconcile query state - ([a496196](https://github.com/vicanso/zedis/commit/a4961965819574259667006989b763d47ba1cf97))
- *(state,ui)* Centralize server tool catalog and split app state persistence - ([848b148](https://github.com/vicanso/zedis/commit/848b1480da8aa38cb19bd0d24e3d2eb6f90382b8))
- *(state,ui)* Unify paged collection engines and collapse kv table fetchers - ([ca5c552](https://github.com/vicanso/zedis/commit/ca5c55231df4bd5b9b02562b06657ecf885139bd))
- *(state,views)* Split server state, bytes editor, and monitor below line-count targets - ([69b67f3](https://github.com/vicanso/zedis/commit/69b67f303c19f051214896488f37f3a55f0a2883))
- *(transfer)* Extract headless key transfer and cross-key scan runners - ([96b35cf](https://github.com/vicanso/zedis/commit/96b35cfd3a1cbee7d21f45118bef75da9d91b8f4))
- *(ui)* Migrate remaining clickable rows and fixed px columns to accessible rem layouts - ([514ccbd](https://github.com/vicanso/zedis/commit/514ccbdb407d389cc96fd9d9382471d1bffd5398))
- *(ui,i18n)* Centralize view timer pacing, localize duration labels, and scale dialogs in rems - ([fadec93](https://github.com/vicanso/zedis/commit/fadec93fd776499406eae40624f1e343d7afa94e))

### 📚 Documentation

- *(changelog)* Recover omitted wrapped-header commits in released sections - ([c7d03ef](https://github.com/vicanso/zedis/commit/c7d03ef18796436b4e43b7c72d2eb4a5120cac8b))

### ⚡ Performance

- *(db,codec)* Index deterministic key-pattern rules and prefilter hessian2 auto-detect - ([f90abb4](https://github.com/vicanso/zedis/commit/f90abb464da218f913f3b209c0c9f07bff7eef5f))

### 🧪 Testing

- *(connection)* Keep object_meta test key within Valkey 9.0 64-byte embstr budget - ([a7492a7](https://github.com/vicanso/zedis/commit/a7492a7644a061e14be99c404e1328f6d4c12ae8))

### ⚙️ Miscellaneous Tasks

- *(ci,deps)* Resolve git2 advisory and stop audit workflow issue spam - ([6715207](https://github.com/vicanso/zedis/commit/67152078312a1a04236aac1cffe19b5b7b1847ca))
- *(release,security)* Redact webhook secrets, slim crate package, and sync privacy and web docs - ([96ac3ee](https://github.com/vicanso/zedis/commit/96ac3ee862a96aa931c3c3ef29abc9e384310984))

## [0.20.1](https://github.com/vicanso/zedis/compare/v0.20.0..v0.20.1) - 2026-12-21

### ⛰️  Features

- *(sidebar)* Group active server and its shortcuts in a distinct card - ([0d9472f](https://github.com/vicanso/zedis/commit/0d9472ffbe509c98bb9b580919a2e7a660d89296))

### 🐛 Bug Fixes

- *(ui)* Scope sibling label a11y element IDs across views - ([3813c77](https://github.com/vicanso/zedis/commit/3813c77e17331c1c78fad9383a07e0f017c653a6))

## [0.20.0](https://github.com/vicanso/zedis/compare/v0.19.0..v0.20.0) - 2026-12-20

### ⛰️  Features

- *(geo)* Show inline validation errors in geo add and distance dialogs - ([c007df6](https://github.com/vicanso/zedis/commit/c007df6de4520501e9e069ea105689cf7f009d0c))
- *(ui)* Refine card hover contrast, json tree toolbar controls, and stream column widths - ([8603d3c](https://github.com/vicanso/zedis/commit/8603d3c8f24395ebe5876b6b2395c0830ad32754))
- *(ui)* Show active unpinned tool in sidebar and unify view mode toggles - ([bc0e628](https://github.com/vicanso/zedis/commit/bc0e62836cc5022a8fe3b06d3ca0fcf0724549fc))
- *(ui)* Deepen dark overlay backdrop and wire reduced-motion fade transitions - ([77a42da](https://github.com/vicanso/zedis/commit/77a42dab91a45bca7f723bf17d7ac542a75befdf))
- *(ui)* Polish scan pacing, telemetry panels, command palette, settings theme, and narrow layout - ([8598826](https://github.com/vicanso/zedis/commit/8598826745e3b4daab07ed255f40f01b94c18cd9))
- Rework first-run onboarding and DB switcher, add View-as value decoders and sidebar tools, and update docs - ([6e4049a](https://github.com/vicanso/zedis/commit/6e4049ab534d3032ec5eebf46175e04a74bb5506))

### 🐛 Bug Fixes

- *(geo)* Anchor map zoom to cursor and release drag outside canvas - ([42eb9ad](https://github.com/vicanso/zedis/commit/42eb9adb59ec22d8b05750967b1658b6e816525d))
- *(sidebar)* Keep resize grab offset, rubber-band limits, and pin collapse toggle anchor - ([6c6ad00](https://github.com/vicanso/zedis/commit/6c6ad0009d66b71f07f6a9f64804fbb37280e76f))
- *(test)* Isolate per-test app state persistence and guard shared global caches - ([7a22557](https://github.com/vicanso/zedis/commit/7a2255771cadd4f1d9edd0653484ed23fa74a2a0))
- *(ui)* Scale overlays, status bar, and filter input cleanly for large fonts and narrow windows - ([c224086](https://github.com/vicanso/zedis/commit/c2240868ead0fff6d90b67c92aec2f6a7862b611))
- *(ui)* Commit overlay rows on click and keep a single global overlay open - ([3152d23](https://github.com/vicanso/zedis/commit/3152d23c7f1f5c466d270b6f03216acb3bf0fb84))
- *(ui)* Scope ZedisCard description element id per card - ([ab9566b](https://github.com/vicanso/zedis/commit/ab9566bd17613518819d547668c97670d1cf17a9))
- *(ui)* Polish key tree density, hoisted folder badges, db typography, and screenshot tooling - ([5ead485](https://github.com/vicanso/zedis/commit/5ead48569b4046c0188e2ceb821e9724ae7bf635))
- *(views)* Clarify hidden-own clients state and declutter narrow kv split inspector - ([ed904bb](https://github.com/vicanso/zedis/commit/ed904bba6af7a6e35dcebc4e43324ab105e7fe0c))
- *(window)* Align secondary window title bar height with main window chrome - ([0333a62](https://github.com/vicanso/zedis/commit/0333a626952e3a58088e692bc69e314e3ac3f196))

### 📚 Documentation

- Update documents - ([75da08d](https://github.com/vicanso/zedis/commit/75da08df13fe670416717aac5b80c55e1ddc494e))

### Polish

- *(ui)* Unify overlay Esc affordances and improve danger dialog shortcut contrast - ([be34a09](https://github.com/vicanso/zedis/commit/be34a094f24a45fc02cfd78a90f21b6cb072b3d9))
- *(views)* Refine welcome step framing, scroll affordances, and add-key type selector - ([da7dc70](https://github.com/vicanso/zedis/commit/da7dc706b704ece91b00021121d688ebbbc52d8d))

## [0.19.0](https://github.com/vicanso/zedis/compare/v0.18.0..v0.19.0) - 2026-12-12

### ⛰️  Features

- *(codec,ttl,clients,docs)* Add nested wrapper peel & CBOR, batch TTL jitter, client aggregation, and docs sync - ([6ff52b0](https://github.com/vicanso/zedis/commit/6ff52b0270b8a95e1c552adc2b6d6de252035067))
- *(ui)* Add friendly error formatting, dismissible status bar errors, and decision-oriented confirm dialogs - ([2bfd6f7](https://github.com/vicanso/zedis/commit/2bfd6f73044d39c8d124efd15d0eb52fda52bc89))
- *(ui)* Overhaul key tree filtering, multi-select, truncation, and sidebar UX - ([94015af](https://github.com/vicanso/zedis/commit/94015af367ff12ab34e53872c6e55a48181309fb))
- *(ui)* Add hex ASCII dump and readable text preview for binary values ([#300](https://github.com/vicanso/zedis/issues/300)) - ([b48c1d0](https://github.com/vicanso/zedis/commit/b48c1d0eaafbf632403ae244d3eeff1a7a683396))

### 🐛 Bug Fixes

- *(deps)* Bump ahash to 0.8.16 for wasm32 and acknowledge rustls ring deprecation - ([e29aa3f](https://github.com/vicanso/zedis/commit/e29aa3f54814148065892d0e7b18010d861f74ca))
- *(key-tree)* Preserve scroll position when selecting a visible key in the tree - ([029723c](https://github.com/vicanso/zedis/commit/029723c2ca3f5887e3b935842b45d921b62ceda5))
- *(ui)* Scale inputs and shell chrome with rem, fix dialog/palette bugs, and align dialog buttons - ([c49ce80](https://github.com/vicanso/zedis/commit/c49ce80d4f4968999f72114d3e887c58d35eef64))
- *(ui)* Resolve Batch 1 P0 accessibility, focus, contrast, and copy defects - ([bb46a56](https://github.com/vicanso/zedis/commit/bb46a563f9bc4fb2547ffc7dfc7aff1c4795099e))

### 🚜 Refactor

- *(ui)* Modernize spinners and cards, stabilize dynamic IDs, add LiveRegion, and update UI baseline - ([782a5b4](https://github.com/vicanso/zedis/commit/782a5b477fea5bddfbaf251e9055d2a9858392d0))
- *(ui)* Standardize empty states with Empty and actionable CTAs across panels - ([ab16b8d](https://github.com/vicanso/zedis/commit/ab16b8dfc8c346645f3f889709f4e40c3c78be7a))
- *(ui)* Migrate inline banners to Alert, add aria_expanded, and enable Editor focus highlight and folding - ([eb1d262](https://github.com/vicanso/zedis/commit/eb1d262bcda361abff9a5400f80804bde7469bf8))
- *(ui)* Split crowded panel headers into two tiers and enforce single primary CTA - ([2f528dc](https://github.com/vicanso/zedis/commit/2f528dc25f388a69deac19325c6b0c899b9480de))
- *(ui)* Unify value editor sub-bar, declutter status bar, and polish shell and kv table controls - ([4fb267d](https://github.com/vicanso/zedis/commit/4fb267df0a365399257ecf52567cf6dc2801461c))
- *(ui)* Adopt TimeField, Diff, DescriptionList, focus traps, and clean a11y debt - ([c6d7857](https://github.com/vicanso/zedis/commit/c6d78574d11863e57378320976b1340b48fdf50e))
- *(ui)* Adopt gpui-kit Alert, Progress, Empty, Tag, Separator, Kbd, and danger menu items - ([5b55f8b](https://github.com/vicanso/zedis/commit/5b55f8b961b533ddac6095a9fdc6d89fa811812b))
- *(ui)* Unify icons on gpui-kit assets and simplify zedis-ui primitives - ([0d1acc9](https://github.com/vicanso/zedis/commit/0d1acc93f1ad46946252b7dca5eb0c1c5503ae05))
- Trim workbench, benchmark, lua debugger and merge info panels into metrics - ([0c12c68](https://github.com/vicanso/zedis/commit/0c12c68c8612c7e4f99e121ec7e47f3dfd8187ca))

### 📚 Documentation

- *(agents)* Align UI standards and gpui-kit skills with gpui-kit 0.11.0 - ([15ea465](https://github.com/vicanso/zedis/commit/15ea46596d64ddd55bedf891701462e1b812c8dc))
- *(readme)* Restore SignPath code signing policy credit and details - ([ddbe14c](https://github.com/vicanso/zedis/commit/ddbe14cf0916851d46bea5efa4bc7988df89c982))
- Add custom decoder guide in English and Chinese - ([6a4506b](https://github.com/vicanso/zedis/commit/6a4506b2fb2785c229575dccc782f5c88967cbe0))

### ⚡ Performance

- *(editor)* Virtualize hex dump rows, release stale JSON tree DOM, and fast-path KvElement decoding - ([a5c694f](https://github.com/vicanso/zedis/commit/a5c694ff38fbb75438c8575d05d046b8e1d6db73))
- *(key-tree)* Eliminate per-key segment allocations, share metadata via Arc, and bound palette top-k - ([4dc6839](https://github.com/vicanso/zedis/commit/4dc6839c47a4ad18c40eaa957aa9e79e52bafaa0))
- *(state)* Narrow ServerInfoUpdated invalidations, skip idle metrics rebuilds, and trim monitor allocations - ([fb7c627](https://github.com/vicanso/zedis/commit/fb7c6276c6b3eb76f86b8279d9097f413d80fcb2))

### 🧪 Testing

- *(connection)* Restore volatile TTL before jitter NX live assertion - ([b098862](https://github.com/vicanso/zedis/commit/b0988625b72b4249d3d87482eceaedea1c205c2d))

### ⚙️ Miscellaneous Tasks

- *(deps)* Upgrade russh to 0.66.1, patch p521/ecdsa, and bump workspace deps ([#309](https://github.com/vicanso/zedis/issues/309)) - ([1b8dee4](https://github.com/vicanso/zedis/commit/1b8dee4058f6955965de83f8f86bffbc416cb97a))
- *(i18n)* Unify ZH/EN terminology glossary and calm copy punctuation across locales - ([01850dd](https://github.com/vicanso/zedis/commit/01850ddcf5e3316d1e5c4ac2dc0410d02d5ba216))
- Update dependencies - ([8e05946](https://github.com/vicanso/zedis/commit/8e059465b4ddfd4bec5d79bb83c9e91c951d797b))

### Build

- *(deps)* Bump the minor-and-patch group with 4 updates ([#306](https://github.com/vicanso/zedis/issues/306)) - ([2f27aa5](https://github.com/vicanso/zedis/commit/2f27aa5516f137bbb380ee5273db565652640c85))
- *(deps)* Bump the minor-and-patch group across 1 directory with 5 updates ([#305](https://github.com/vicanso/zedis/issues/305)) - ([babf548](https://github.com/vicanso/zedis/commit/babf5482d9a45ccc8fcbe0f061e02b5a20a1f747))
- *(deps)* Bump tray-icon from 0.26.1 to 0.27.0 ([#304](https://github.com/vicanso/zedis/issues/304)) - ([c76cbe4](https://github.com/vicanso/zedis/commit/c76cbe4c4add81d236300deb7dbec6910f48fc67))
- *(deps)* Bump curve25519-dalek to 5.1.0 ([#302](https://github.com/vicanso/zedis/issues/302)) - ([cd5ba06](https://github.com/vicanso/zedis/commit/cd5ba0697ff7896dd274ed284a63b97203d6d38c))
- *(deps)* Update redb to 5.0.0 and bump workspace dependencies ([#296](https://github.com/vicanso/zedis/issues/296)) - ([e351ed1](https://github.com/vicanso/zedis/commit/e351ed141fcf760e9aa49e49b0593837c7822060))
- *(deps)* Bump the minor-and-patch group across 1 directory with 9 updates ([#301](https://github.com/vicanso/zedis/issues/301)) - ([dd453c9](https://github.com/vicanso/zedis/commit/dd453c9b47bc1842d743b5c45a3ecf5f49d78d81))
- *(deps)* Upgrade gpui-kit to 0.11.0 and add libxkbcommon-x11-0 deb dep - ([671b0a2](https://github.com/vicanso/zedis/commit/671b0a242f7d5e6af1777557046f0a5438b013b3))

## [0.18.0](https://github.com/vicanso/zedis/compare/v0.17.0..v0.18.0) - 2026-11-22

### ⛰️  Features

- *(core,ui,connection,deps)* Migrate chrono/humantime to jiff, improve delete confirm keyboard UX, add KiviDB smoke lane, and bump libz-sys (fixes #270, fixes #280, fixes #281, fixes #282, fixes #283) - ([40b3d25](https://github.com/vicanso/zedis/commit/40b3d25f618d556cb232eaafe1c3c27fd2024129))
- *(key-tree)* Sort numeric keys and folders in natural order - ([f5bf29c](https://github.com/vicanso/zedis/commit/f5bf29c63f742f03d04288d10eceaaa0d381c263))
- *(key-tree)* Support deleting selected folders via delete_key shortcut ([#285](https://github.com/vicanso/zedis/issues/285)) - ([60d84a6](https://github.com/vicanso/zedis/commit/60d84a6185f38b316d10a392eb380de8ddc10ce8))
- *(key-tree)* Persist flat list display preference - ([4c75be6](https://github.com/vicanso/zedis/commit/4c75be64906799f15f27d421ecccd12d82137d68))
- *(servers)* Fill the connection form from a pasted connection string ([#279](https://github.com/vicanso/zedis/issues/279)) - ([65bef9b](https://github.com/vicanso/zedis/commit/65bef9b36b3218e58637d7ce24a49b49c2cfcb1b))
- *(settings,editor)* Support configurable editor font size - ([1f704c5](https://github.com/vicanso/zedis/commit/1f704c59a24be4d088e3089431a20781fdd359e7))
- *(ui)* Add open and copy row actions to hotkeys panel - ([d7ac993](https://github.com/vicanso/zedis/commit/d7ac993a7417a31a08e3a01b15b46d74722faead))
- *(ui)* Add JSON editor and tree preview to value search - ([be95231](https://github.com/vicanso/zedis/commit/be95231fcddf725be80b26f857c449416f2c48ec))

### 🐛 Bug Fixes

- *(core)* Preserve JSON key order on local tree member deletion - ([9ef00b1](https://github.com/vicanso/zedis/commit/9ef00b143a26bbe37861293d329a2da25d047b58))
- *(ui)* Scope sibling label a11y IDs, scale hex/JSON tree views, and tighten narrow editor toolbar - ([a3d0664](https://github.com/vicanso/zedis/commit/a3d06643718a91ebfb5bf1a1efd7daadc5616852))
- *(ui)* Unify status bar control sizing and prevent narrow-width clipping - ([d037b64](https://github.com/vicanso/zedis/commit/d037b649851024990b37ca2e159700eb56cb6170))

### 🚜 Refactor

- *(ui)* Restrict monospace font overrides to data regions - ([f0fd38c](https://github.com/vicanso/zedis/commit/f0fd38cf8ce955379adae4eaea5a57ddd00ab23b))
- *(ui)* Unify remaining panel headers with panel_header - ([0f4d4cb](https://github.com/vicanso/zedis/commit/0f4d4cb97aad14ea526545080e7ddd85222be88a))
- *(ui)* Replace hardcoded container radii with theme tokens - ([414c153](https://github.com/vicanso/zedis/commit/414c153a09e6bc46828e28b80bfb12bb8409485c))
- *(ui)* Resolve inspection findings across tokens, widgets, views, and locales - ([30d2d57](https://github.com/vicanso/zedis/commit/30d2d579171c6b62061961b19fae49223b265161))

### 🎨 Styling

- *(ui)* Refine sidebar selection states, focus rings, and rail layout - ([3574cb6](https://github.com/vicanso/zedis/commit/3574cb61ae63760fa888521ac75e99578b228071))

### 🧪 Testing

- *(connection)* Wait for primary to mark replica online before FAILOVER - ([c078d8a](https://github.com/vicanso/zedis/commit/c078d8a16c5c73843acbccdae9cda38c857d1fc5))
- Replace fixed sleeps and tight retry counts with deadline-based polling - ([ba7ccbd](https://github.com/vicanso/zedis/commit/ba7ccbd4694281feb635093f09581099a02e4aa8))

### ⚙️ Miscellaneous Tasks

- Require CLA checkbox acceptance on pull requests - ([3a68729](https://github.com/vicanso/zedis/commit/3a687290072fddf0a1a0ac8849ca9e70392b4aec))

### Build

- *(deps)* Bump the minor-and-patch group across 1 directory with 4 updates ([#284](https://github.com/vicanso/zedis/issues/284)) - ([58ecc39](https://github.com/vicanso/zedis/commit/58ecc391eed44b0782e1899292721156ebf50f57))
- *(deps)* Bump quick-xml from 0.41.0 to 0.42.0 ([#278](https://github.com/vicanso/zedis/issues/278)) - ([8a7d7e2](https://github.com/vicanso/zedis/commit/8a7d7e26c4a769f6910ef60e031836e7e33af485))

## [0.17.0](https://github.com/vicanso/zedis/compare/v0.16.0..v0.17.0) - 2026-11-15

### ⛰️  Features

- *(bridge)* Share online client presence across multi-bridge stores - ([7920c66](https://github.com/vicanso/zedis/commit/7920c667c8aa703c855a5ab1c6cede943dd661a6))
- *(bridge)* Support storing bridge configuration and state in Redis with hybrid TTLs - ([2cc80f9](https://github.com/vicanso/zedis/commit/2cc80f941b6de3dfb01610c91557aa6a8a685db2))
- *(connection,ui)* Add optional RESP3 negotiation and unwrap RESP3 reply attributes - ([fd21338](https://github.com/vicanso/zedis/commit/fd21338cc6e20118fe879349863436e853f08183))
- *(hash,key-tree)* Add expiring-fields filter toggle and initial field TTL on hash creation - ([7b67078](https://github.com/vicanso/zedis/commit/7b670788afcf1c90b58f278d0e29f547dc670241))
- *(sentinel)* Subscribe to sentinel pubsub failover events - ([59199aa](https://github.com/vicanso/zedis/commit/59199aac7c5742e86a00f7a5dcc6bae347db93c0))
- *(stream)* Add pending entries filter, batch XACK, entry jump, and consumer quick-pick - ([b19e434](https://github.com/vicanso/zedis/commit/b19e434014fbce4eb9fbf073991d0ba16ad7b285))
- *(ui)* Wire LCS, SMISMEMBER, and HRANDFIELD dialogs into key editors - ([89ac8a7](https://github.com/vicanso/zedis/commit/89ac8a78fe74fd0534c7907159b35763aba6cf4f))
- *(ui)* Auto-split multi-line and delimited paste across collection add-item rows - ([36f8fc4](https://github.com/vicanso/zedis/commit/36f8fc439f379b93ddc5eb8ab85979b1d17cc18d))
- *(ui)* Support adding multiple elements when creating or editing collection keys ([#269](https://github.com/vicanso/zedis/issues/269)) - ([96e473c](https://github.com/vicanso/zedis/commit/96e473c7697fecf15739a749a5b371e5cf3b9931))
- *(ui,connection)* Support batch multi-element creation and paste splitting for collections ([#269](https://github.com/vicanso/zedis/issues/269)) - ([5c132bb](https://github.com/vicanso/zedis/commit/5c132bbe1097838f4a70934bae4c18aacf73711a))
- *(ui,connection)* Add XML/YAML codecs, pattern bulk ops, BITFIELD_RO, sentinel replicas, and LCS/SMISMEMBER/HRANDFIELD - ([645f2c6](https://github.com/vicanso/zedis/commit/645f2c661e213eee52f374477cf615ec274ef5cc))
- *(ui,connection,db)* Add query workbench, chunked string paging, cli script export, memory remediation, and module/queue ops - ([c9fb665](https://github.com/vicanso/zedis/commit/c9fb665ceb06f2caa72a8a835d029733e4cc3c28))
- *(web,bridge)* Support diagnosing unsaved and edited connections in server form - ([8bbd5a4](https://github.com/vicanso/zedis/commit/8bbd5a4633ff42dc249bf6667fb79f88c6ebadc5))
- *(web,connection,bridge)* Enable cluster and replication topology panel in browser build - ([353ca3b](https://github.com/vicanso/zedis/commit/353ca3b6603fa7a6c8cbcd33ddcc42039ba5db64))
- Add cluster Lua debugging, prefix watch, paced MONITOR replay, and split oversized modules - ([d8dfa17](https://github.com/vicanso/zedis/commit/d8dfa17ec4f15b8ab57e014b8daa9ecf2ab34a39))

### 🐛 Bug Fixes

- *(bridge,web)* Return detailed error reason with 400 when server dial fails - ([a99bd96](https://github.com/vicanso/zedis/commit/a99bd96f12a752a222850039668cebfbb7324587))
- *(connection)* Support cross-slot rename, BITOP, PFMERGE, and cluster StreamTail - ([f7da5b1](https://github.com/vicanso/zedis/commit/f7da5b17d4034a9101b03936b272b117d6d9ea9a))
- *(connection,ui)* Probe LCS command availability and move live assertion out of dragonfly smoke test - ([8db8a97](https://github.com/vicanso/zedis/commit/8db8a976ef5c368f7432fb07b15eac0e81f7d578))
- Keep list order, overlay scrolling, and exact stream jumps (#272 #273 #274 #275) - ([7f5e293](https://github.com/vicanso/zedis/commit/7f5e293d621d77d59e4ece95f5539578949c63ad))

### 📚 Documentation

- *(agents)* Add file and function size modularity rules to AGENTS.md - ([5475508](https://github.com/vicanso/zedis/commit/54755085872394638d3dd0ab9dcce6b43266485f))
- *(web)* Document Redis/Valkey store support and add live demo link - ([32688f7](https://github.com/vicanso/zedis/commit/32688f7a879b43f92e67740ee922ec80262b6929))

### 🧪 Testing

- *(connection)* Write stream entries concurrently while StreamTail blocks on cluster - ([5eca6f3](https://github.com/vicanso/zedis/commit/5eca6f33b5cb6c5c7370bbab2c70efe6f6860b23))

### Build

- *(deps)* Bump the minor-and-patch group with 4 updates ([#271](https://github.com/vicanso/zedis/issues/271)) - ([1c64436](https://github.com/vicanso/zedis/commit/1c64436332c0f6852a98a3bfcdabc1f8cb354bef))

## [0.16.0](https://github.com/vicanso/zedis/compare/v0.15.2..v0.16.0) - 2026-11-03

### ⛰️  Features

- *(bridge)* Add troubleshooting_report MCP tool and update role hint - ([e3d4e01](https://github.com/vicanso/zedis/commit/e3d4e01a6cfc4b246bc3ab28b062737fad36f8fb))
- *(editor)* Add live key timeline dialog with keyspace event watch and value diffs - ([a9712ea](https://github.com/vicanso/zedis/commit/a9712ea7f7a548c091b4147d466ef122b195fe98))
- *(lua)* Add interactive Lua script debugger (SCRIPT DEBUG) - ([0308a8e](https://github.com/vicanso/zedis/commit/0308a8e77470b5301991b562a502873b3369a516))
- *(memory)* Infer keyspace schema patterns and export data dictionary - ([ba7508b](https://github.com/vicanso/zedis/commit/ba7508ba2166e49008265546cc7b27685cca0432))
- *(metrics)* Add opt-in per-server threshold alerts and notifications - ([7646bd9](https://github.com/vicanso/zedis/commit/7646bd9863f9261b3e4a7297cea81da25e15d5eb))
- *(migration)* Add pattern scan source, resumable job checkpoints, live follow sync, and verify compare jump - ([b5cb0ad](https://github.com/vicanso/zedis/commit/b5cb0ad7367699a5db7b2732f1b37277ba026c28))
- *(migration)* Add rate limiting, pause/resume, and post-copy verification - ([7b18333](https://github.com/vicanso/zedis/commit/7b18333f85250b13cb4b8d2913f9d8a35961f4a9))
- *(monitor)* Add command-count sampling, 2D cross-tab aggregation, and summary export - ([b39f17a](https://github.com/vicanso/zedis/commit/b39f17ac7238df7cbb973c58c18262b0ff109636))
- *(script-viewer)* Add optional encode command write-back and JSON import/export - ([5ce4f03](https://github.com/vicanso/zedis/commit/5ce4f031df282fa80ece9141bf415c8c5bb0df7f))
- *(ui)* Add zedis:// deep links and copy-link-to-key action - ([3065f6a](https://github.com/vicanso/zedis/commit/3065f6af37185925b376ee54f65e542ffa03bf8e))
- *(ui,connection,db)* Add key timeline persistence, cluster lua debugging, and monitor read-only replay - ([6205a1e](https://github.com/vicanso/zedis/commit/6205a1eda09812878f2c974b5016da9f30f59715))
- *(web)* Support SCRIPT KILL and FUNCTION KILL in browser via bridge - ([71d892c](https://github.com/vicanso/zedis/commit/71d892c04b44c937cbb4ec6d8734c8bde5f558f8))
- *(web)* Support JSON and CSV readable key import in browser - ([0cf74fd](https://github.com/vicanso/zedis/commit/0cf74fd1481116f75faf333394e93aa1e5baf521))
- *(web)* Support server-to-server key copy and compare copy-to-target in browser - ([a6463a3](https://github.com/vicanso/zedis/commit/a6463a3a7115b208b42ba332890ad604d6786805))

### 🐛 Bug Fixes

- *(benchmark, migration)* Follow the bench prefix, restore a resumed copy, and report a failed file dialog (#263, #264, #265) - ([d939687](https://github.com/vicanso/zedis/commit/d9396874890d439f551892fae5554fa07673d0cd))
- *(key-tree)* Preserve rows and expanded folders across paged refreshes - ([60330e2](https://github.com/vicanso/zedis/commit/60330e220e0f158f7e3e09452410efa2b932bce1))
- *(ui)* Report a file dialog that cannot open, and keep that error readable (#265, #267) - ([2a252d0](https://github.com/vicanso/zedis/commit/2a252d0d442992c9916063c5cd381927877cf74b))
- *(ui,connection)* Resolve compare tab selection, copy target default, benchmark prefix, and key tree deep-link highlight (#259, #260, #261, #262) - ([95c94d9](https://github.com/vicanso/zedis/commit/95c94d9e63da8d7607dfeeaf6016c793680659db))

### 🚜 Refactor

- *(views)* Split kv_table, memory_analysis, slowlog_editor, and terminal into submodules - ([34983a8](https://github.com/vicanso/zedis/commit/34983a82afa548735ec4a79355f0467f1a960c44))

### 📚 Documentation

- *(agents)* Add differentiation feature plan - ([c5e22df](https://github.com/vicanso/zedis/commit/c5e22df810ac3346415f6cb7d8b924ffec3bffaf))
- *(readme)* Fix demo video embed and replace user-attachments image links - ([74f0186](https://github.com/vicanso/zedis/commit/74f01861db20c8e2e7a82a1c9a6edd540cb07141))
- *(readme)* Use local docs/images paths for gallery screenshots - ([1e75a14](https://github.com/vicanso/zedis/commit/1e75a140f6f1f379a0f9f6cf49fbbdccb2c6b228))

### ⚙️ Miscellaneous Tasks

- *(ci)* Scope GITHUB_TOKEN in workflows and update yanked crypto-bigint - ([b0ce9a4](https://github.com/vicanso/zedis/commit/b0ce9a4a6f6e815a76ec15fb394155e7f97605ac))

### Build

- *(web)* Pin wasm nightly toolchain to nightly-2026-10-07 - ([09aeb82](https://github.com/vicanso/zedis/commit/09aeb8239c47f6698fe53f304e5702f8159a4a86))

## [0.15.2](https://github.com/vicanso/zedis/compare/v0.15.1..v0.15.2) - 2026-10-31

### ⛰️  Features

- *(updater, title-bar, locales, docs)* Open the update chip's notes in a popover with Skip and Update and restart - ([ab25111](https://github.com/vicanso/zedis/commit/ab25111797be886291d39b430c2cd554941c36b5))

### 🐛 Bug Fixes

- *(title-bar)* Keep a double-click zoom from snapping back - ([5ce8756](https://github.com/vicanso/zedis/commit/5ce8756c8eefb4cf7f5a0b3fa007b1d592e2ead6))

### 🚜 Refactor

- Add audit ignore - ([5462855](https://github.com/vicanso/zedis/commit/5462855e659cd2a43883ccf2457191e454ee6627))

### ⚙️ Miscellaneous Tasks

- *(audit)* Run rustsec/audit-check only on schedule and dispatch to avoid check-run 404 race - ([1bf24b8](https://github.com/vicanso/zedis/commit/1bf24b8b1fc59c8cfc50efadd1bbb0d7c0e520f7))
- Bump rust-version MSRV to 1.98.0 and add AGENTS.md - ([ff9b010](https://github.com/vicanso/zedis/commit/ff9b010bf622343d930c4c5cfa2e40133ded4fe4))

## [0.15.1](https://github.com/vicanso/zedis/compare/v0.15.0..v0.15.1) - 2026-10-26

### ⛰️  Features

- *(views, connection, locales)* Act on the seven UX suggestions #235–#241 - ([f4f9b45](https://github.com/vicanso/zedis/commit/f4f9b45f7279ba36584e0eb28d5f63e76b6f2d75))

### 🐛 Bug Fixes

- *(deps)* Bump tokio to 1.54.1, ctutils to 0.4.5 and crypto-bigint to 0.7.6 for RUSTSEC-2026-0384/0385/0387 (#232, #233) - ([ee4aa6b](https://github.com/vicanso/zedis/commit/ee4aa6b2577db4678669b7a28c157e6617a782eb))
- *(search)* LOAD the grouped fields for FT.AGGREGATE on valkey-search - ([ebfb0d9](https://github.com/vicanso/zedis/commit/ebfb0d9316655dd4d600e592ee8253754e4db845))
- Fix accesskit #835 - ([8736389](https://github.com/vicanso/zedis/commit/873638991c190c4936bd721bd1b704f4f2f3e921))

### 🧪 Testing

- *(connection)* Pad value-search SCAN so Valkey 9 still pages - ([a14878c](https://github.com/vicanso/zedis/commit/a14878cecb416917198b2d61eaf56d57689c7202))
- *(db)* Import only the backup round-trip's own rows - ([1750b1a](https://github.com/vicanso/zedis/commit/1750b1a81c29dddd6bd906850be878a357422442))

## [0.15.0](https://github.com/vicanso/zedis/compare/v0.14.0..v0.15.0) - 2026-10-21

### ⛰️  Features

- *(bridge, audit)* Push audit lines to a Feishu / DingTalk / WeCom / Slack bot or any URL with --audit-webhook, signed where the bot checks, never a plain write - ([9b06764](https://github.com/vicanso/zedis/commit/9b0676420ec71e6d2c15dcdd8102ff536c6f13ba))
- *(bridge, docs)* Compress the API's answers per request with zstd or gzip from 1 KiB, leaving the page's prebuilt files as they are - ([9fb6f80](https://github.com/vicanso/zedis/commit/9fb6f80f1b7463125f221b647cb5420be7f327a5))
- *(bridge, web, gui)* Registered accounts with setup token, invitations, account page and users import - ([22542a7](https://github.com/vicanso/zedis/commit/22542a7d38b3586fcc02e8f43f92df573e0be616))
- *(bridge, web, gui, connection)* A locked account for demonstrations, which keeps its password, its tokens and no rows of its own - ([ccb385a](https://github.com/vicanso/zedis/commit/ccb385a86225cfe8b959fd0872baadcc79bff6c5))
- *(bridge, web, gui, connection)* Ask for an account and wait for an administrator's approval (--signup approval), beside the invitations - ([9b2d033](https://github.com/vicanso/zedis/commit/9b2d033e322457d6b95de13f1d9cfe9739659da6))
- *(bridge, web, gui, connection)* ADR 18, the bridge's stores in PostgreSQL or MySQL, import-local and the audit viewer - ([c4279e6](https://github.com/vicanso/zedis/commit/c4279e68551431ef746d1288058798ea94a9a192))
- *(bridge, web, gui, db)* The page's favorites, history, key notes, scripts and settings are kept on the bridge - ([4feaac2](https://github.com/vicanso/zedis/commit/4feaac2f64302f0434d0e0a0f67fc04cc4c633bc))
- *(bridge,web,account)* Settle a deleted account's own entries, default admin token expiry, refresh page data while open - ([b01b479](https://github.com/vicanso/zedis/commit/b01b47990afbe3ba128d139dec65deeb6ba4d16e))
- *(copy, connection)* Check a cross-server key copy first and say what re-creating it by type leaves behind - ([1bb0ea0](https://github.com/vicanso/zedis/commit/1bb0ea0f0c9b7cd5fae9657cb87e8cf8891cba49))
- *(deps, web, gui, ui, docs)* Move to gpui-kit 0.8.0, highlight the page's editors with syntect up to 512 kB, scroll the workspace tab strip sideways, and fit a text-table column to its widest cell on a double-click - ([ce98791](https://github.com/vicanso/zedis/commit/ce98791300a04f13956345a59fbac911168f5e8d))
- *(gui, docs)* Settings picks whether a JSON value, or a collection's JSON element, opens as text or as a tree, and the value diff keeps the layout last used - ([56b5bd0](https://github.com/vicanso/zedis/commit/56b5bd069876ed227f28cbfe546e4c994b96cadb))
- *(gui, web, connection, core, docs)* A troubleshooting report reads the server once and saves it as Markdown or HTML with this session's findings, and the slow log reads CONFIG GET as one command - ([0e91143](https://github.com/vicanso/zedis/commit/0e91143e48c993b524f9612cc2d76d5db16fe4a8))
- *(mcp, monitor, topology, bitmap, core)* Slowlog_summary / hotkeys / memory_summary MCP tools, timed MONITOR samples counted by client / command / key prefix, per-master keys and slot-share skew on the Load tab, bit edits behind an Edit bits switch - ([412485d](https://github.com/vicanso/zedis/commit/412485d904feeaefd697a4d9bf644c72116866de))
- *(release, updater)* Ship GPUI Fast builds for Windows and Linux and keep each install on its own build - ([89cd737](https://github.com/vicanso/zedis/commit/89cd737acca1c6ace4289e9fe28ae931a24ea47b))
- *(value-search, connection)* Search one key type and continue a stopped search from its cursors - ([a2af7f2](https://github.com/vicanso/zedis/commit/a2af7f205808e7a500bf49c721c31197b50106a4))
- *(web, bridge)* Bring multi-db search, compare, Pub/Sub, keyspace events, MONITOR, recycle bin and metrics history to the browser - ([30af915](https://github.com/vicanso/zedis/commit/30af915df1acecb280d130cc060334c27f0de000))
- *(web, bridge, gui, connection, docs)* A page diagnoses a connection through the bridge, exports keys as a JSON or CSV download, opens a value too large to save read-only, and lists who is online on which servers - ([61e5179](https://github.com/vicanso/zedis/commit/61e5179e8d65c253a0e37b9d051e768668a356db))
- *(web, gui, connection)* The account page is a GPUI dialog behind a BridgeAccounts seam - ([118f312](https://github.com/vicanso/zedis/commit/118f31277d47d2dc5ff141b5b56a03e08a4be797))
- *(web, gui, db, connection, bridge, docs)* A page downloads every export and picks files to import, decodes Protobuf values with viewers the bridge keeps, and remembers the terminal's history in the browser with credentials blanked - ([c952344](https://github.com/vicanso/zedis/commit/c952344760af6e74c027a128dfb84225a16430bb))

### 🐛 Bug Fixes

- *(bridge)* Serialize server-list edits so overlapping changes stop dropping each other's entries - ([e95e817](https://github.com/vicanso/zedis/commit/e95e8176f2303a82ad05f83256fdfaec52fcb9eb))
- *(bridge, docs)* A schema step cut short is run again at start, released migrations are pinned and kept LF, and the guides say to use :nightly until the next release - ([5ac9667](https://github.com/vicanso/zedis/commit/5ac9667726f9b4ba19b8480383f9a731b98dc22d))
- *(bridge, gui, docs)* Who is online is an administrator's to read, like the account list, and no longer every full account's - ([95c1b20](https://github.com/vicanso/zedis/commit/95c1b20ef33fb97e8c84cb8327297bed53dce480))
- *(bridge, web)* The bridge fills in the page's asset map as it serves it, and the git filter goes - ([593d6e2](https://github.com/vicanso/zedis/commit/593d6e2e63dd9f7abf6dbeeb9da788ef15ebb132))
- *(connection, gui)* A bridge error reply is an error in the browser, and the empty editor offers New key only where a key can be made - ([55f5eca](https://github.com/vicanso/zedis/commit/55f5ecaf979840da8104c129463c0e1e03ef519c))
- *(gui, docs)* The audit's new search clears the picked line and its event field shows its placeholder whole; ADR 18 records the bridge's measured size - ([f50b223](https://github.com/vicanso/zedis/commit/f50b22367e15b5958804a2b373f716e07cda16ae))
- *(topology, locales)* Localize the Sentinel failover, reset and remove confirm bodies - ([f02a4de](https://github.com/vicanso/zedis/commit/f02a4de42c8f786105da69bbec927bb7272fb714))
- *(value-search, deps, locales)* Name the match cap when the match list fills ([#230](https://github.com/vicanso/zedis/issues/230)) and bump rustls-webpki to 0.103.16 ([#231](https://github.com/vicanso/zedis/issues/231)) - ([e8ac49c](https://github.com/vicanso/zedis/commit/e8ac49c4b3ba69927aea2edbd32a6c692e1eb5f7))
- *(web)* Every glyph is antialiased grayscale, so Latin words and digits in a Chinese line no longer show colour fringes - ([3df2281](https://github.com/vicanso/zedis/commit/3df2281da4ae337ca0ad1824bb34f616682ae197))

### 🚜 Refactor

- *(bridge)* Keep the server list, recycle bin, metrics and audit log behind store traits, and seal the bin's values - ([5aa2e20](https://github.com/vicanso/zedis/commit/5aa2e20dfad23fb4f2272cd1d1cf926ccfd8f55a))
- *(bridge, docs)* Split the bridge's api.rs and accounts.rs into modules by family, moves only, and its main() into start-up functions, and add the phased refactor plan - ([3fd44e2](https://github.com/vicanso/zedis/commit/3fd44e24e0a7b9b3d5d2acbc1ebceee34d81fe8c))
- *(connection)* Move TLS dialing out of ssh_tunnel.rs into tls_connection.rs - ([70ad069](https://github.com/vicanso/zedis/commit/70ad069cd04f174c2b8131a16c8a8d9e92e2a5ea))
- *(connection, docs)* Split ssh_tunnel.rs, config.rs and manager/client.rs into submodules of whole items, every outside path re-exported, the live suite with SSH run before and after - ([0604a68](https://github.com/vicanso/zedis/commit/0604a68ba371e6f95fb293da4dea974a1543ff35))
- *(connection, docs)* Split the live tests into tests/live/ modules by feature with the fixtures in main.rs, names and CI filters unchanged, and list the operations without a live test - ([cb3cb50](https://github.com/vicanso/zedis/commit/cb3cb50db500bdc409f7a65330a2d95f41c1662a))
- *(core, db, docs)* Remove two helpers nothing called, give KeyMetadata its container serde default, and record the core and db pass - ([52facc6](https://github.com/vicanso/zedis/commit/52facc62a9733e0bb007f25432f65d89e6595deb))
- *(gui, docs)* Split the updater into check, manifest, download and install modules with tests for the download's checksum and the mirror fallback first - ([c78ad4e](https://github.com/vicanso/zedis/commit/c78ad4e82315e2d950084b0f32f98b1bdea15cf4))
- *(gui, docs)* Move the workspace tab strip into root/tabs.rs and the root's constructor into named parts with UI tests for the strip first, and record the panel and confirm checks - ([b54fde5](https://github.com/vicanso/zedis/commit/b54fde5d22a7db6aec930fdfcbffed2a0c9646b9))
- *(gui, docs)* Split the status bar into tools menu, server status, telemetry and editor controls modules with UI tests first, and reduce motion in UI tests so a dialog's button stays where the click was aimed - ([2ffdd87](https://github.com/vicanso/zedis/commit/2ffdd8717d45975ef71d75c0a95094e46b4770e6))
- *(gui, docs)* Lift the browser's statement-level target gates into function pairs, named seams and web modules, ask this_build for the Kill and AI buttons, with tests for the moved desktop arms first - ([b22963a](https://github.com/vicanso/zedis/commit/b22963af7399d19cd6d5b4d7f52fa9b0b9a33835))
- *(gui, docs)* Split seven of the longest view functions — key tree row and keyword bar, editor key bar, sidebar list, settings constructor, server form and servers page — into named parts, with UI tests for each first and a lock for the shared server list - ([5590760](https://github.com/vicanso/zedis/commit/5590760e624448fbb539fbec33c2e8eb29b035b7))
- *(states, docs)* Group ZedisServerState's fields into seven sub-structs holding the logic that touches only them, with tests for their events first, and name the background refreshes once on ServerTask - ([e22ca9a](https://github.com/vicanso/zedis/commit/e22ca9ab285ecdae0080a104373263327d1d4291))
- *(web, docs)* Split the bridge transport into one submodule per seam it carries, with tests for the server list's save, the bin and metrics routes and the session, lock and watch routes first - ([2d90e1f](https://github.com/vicanso/zedis/commit/2d90e1f20e87e98d4737b2efb38a7f3f93546370))

### 📚 Documentation

- *(adr)* ADR 17 amended, the account page is drawn by the app - ([337dceb](https://github.com/vicanso/zedis/commit/337dceb3988b1d4536483c6afd9ac7717fb78725))
- *(adr)* ADR 17, the bridge registers its accounts and keeps its data behind stores - ([6ef4ea1](https://github.com/vicanso/zedis/commit/6ef4ea1be3be95ee5ed1f579a75db5544a69717d))
- *(bridge, readme)* A PostgreSQL and MySQL storage guide with Docker commands and the schema, linked from the READMEs - ([ea6f195](https://github.com/vicanso/zedis/commit/ea6f195781f736e0fa5eb82f95e0f9f96d0422ec))

### 🧪 Testing

- *(connection)* Wait out another test's background save before the live BGSAVE check on Valkey - ([3b365a2](https://github.com/vicanso/zedis/commit/3b365a28a009446dce705eb67b0a57237d17d487))

### ⚙️ Miscellaneous Tasks

- *(audit)* Ignore the zbus 5 unmaintained advisories and move off the yanked inout 0.2.3, closes #227, closes #228, closes #229 - ([e446162](https://github.com/vicanso/zedis/commit/e44616212acdbb409147969ba5ad3b7f8f0852bf))

## [0.14.0](https://github.com/vicanso/zedis/compare/v0.13.0..v0.14.0) - 2026-10-17

### ⛰️  Features

- *(bridge)* Count who is online — a client goes offline after five minutes without a request, logged as it comes and goes, listed for full accounts by GET /v1/clients - ([7c1a582](https://github.com/vicanso/zedis/commit/7c1a58252435cedabe52f4c0fa1c62304556cb03))
- *(bridge, mcp)* Per-account MCP tokens — zedis-bridge token new, Bearer accepted at /v1/mcp only, hashed in the users file, named in the audit log - ([649fa05](https://github.com/vicanso/zedis/commit/649fa05e6025955e6197e77d51963c3b179c1aa4))
- *(build)* Bump gpui-kit to 0.7.3 and ship a GPUI Fast image on macOS - ([f5c9cf4](https://github.com/vicanso/zedis/commit/f5c9cf477f9d7e7ed668c0573299d0f96e7c4e65))
- *(bytes-editor, topology)* Open Hex on a read-only dump with offset and ASCII and edit it on request, keep the viewer across a save, red confirms for REPLICAOF and forced failovers ([#215](https://github.com/vicanso/zedis/issues/215)) - ([49d283b](https://github.com/vicanso/zedis/commit/49d283b68055ecffb99042ae854959fea18fef67))
- *(key-tree, kv-table, hash, connection)* Set and remove a hash field's TTL from its row menu, Set TTL / Remove TTL on one key, no name tooltip over an open key menu, one shared TTL dialog (#225 #226) - ([15fe385](https://github.com/vicanso/zedis/commit/15fe385513796221d4fc4c03bd6bf9db6f89f79e))
- *(sidebar)* Right-click menu on a connection — open, new tab, edit, clone, diagnose, move to group, disconnect / reconnect, delete ([#204](https://github.com/vicanso/zedis/issues/204)) - ([904534c](https://github.com/vicanso/zedis/commit/904534c04d760c4669eed538e4d6d7dac77eefcb))
- *(value-diff)* Draw the diff with gpui-kit's Diff component, side by side or unified - ([5085f51](https://github.com/vicanso/zedis/commit/5085f51ccd0ca339be08dede152b6fb6c9542aa0))

### 🐛 Bug Fixes

- *(charts, metrics)* Tick line charts at round values their labels can tell apart and keep the x labels' last pair from touching ([#200](https://github.com/vicanso/zedis/issues/200)) - ([39bb667](https://github.com/vicanso/zedis/commit/39bb667fded787ab26c57435de89fd24319bbc08))
- *(config-editor, connection)* List each config alias once under the server's own name, the alias beside it ([#202](https://github.com/vicanso/zedis/issues/202)) - ([fcfbbba](https://github.com/vicanso/zedis/commit/fcfbbba0ae9493e1683349dff1d3513321575d7c))
- *(dialogs, editor, key-tree, i18n)* Red destructive confirms with Return as Cancel, one recycle-bin name, Close on info dialogs, duration TTLs for hash fields and GETEX, multi-line Add Key value, keep focus after setting a TTL (#210 #213 #214 #216 #218 #220) - ([0705788](https://github.com/vicanso/zedis/commit/0705788e49f5bab7b5a1031ac95227e679f53472))
- *(i18n, terminal)* Re-word kept views' placeholders on a language change and translate the terminal's own labels ([#198](https://github.com/vicanso/zedis/issues/198)) - ([b32ea82](https://github.com/vicanso/zedis/commit/b32ea82ddd0baff5b2eae85efd581ddbbffa29a2))
- *(key-tree)* One cleanup for every key delete, so a folder delete also closes the open key and leaves recent keys ([#197](https://github.com/vicanso/zedis/issues/197)) - ([3003099](https://github.com/vicanso/zedis/commit/30030994a7ed37fd31c54caaadd8dd8b5873a9b9))
- *(key-tree)* Make the multi-select checkbox a real checkbox and keep the inline delete off its rows ([#196](https://github.com/vicanso/zedis/issues/196)) - ([849272c](https://github.com/vicanso/zedis/commit/849272c2c354226853c44bfc6007faf92c31709e))
- *(key-tree, trash)* Keep a multi-selection deleted together in the recycle bin, up to 100 keys ([#195](https://github.com/vicanso/zedis/issues/195)) - ([7b45e3c](https://github.com/vicanso/zedis/commit/7b45e3c6b49e14168cf476e794b7d071084d3fdd))
- *(kv-table, clients)* Show every row again when a filter box is cleared with × or Escape ([#194](https://github.com/vicanso/zedis/issues/194)) - ([34a621a](https://github.com/vicanso/zedis/commit/34a621a33bfda116dc927e5649b6087930c076a7))
- *(palette, recent-keys, multi-search, key-tree, editor)* Placeholders follow a language change, folder tag tooltip in the chosen language, a viewer picked on the status bar leaves the bitmap grid (#222 #224) - ([d967f26](https://github.com/vicanso/zedis/commit/d967f262aa406ea106a123e8d73139d3e9e886ff))
- *(root, palette, sidebar, kv-table, connection)* Close a deleted connection's tabs and keep an emptied server list empty, recycle bin and tool dialogs in ⌘K, New Group… in Move to Group, row menu on collection tables (#209 #217 #219 #221) - ([3384981](https://github.com/vicanso/zedis/commit/33849810a57fb35a41728634b1cecdaa35a1746f))
- *(server-load, connection)* Order Command Stats rows by name within ties so a refresh no longer reshuffles them ([#199](https://github.com/vicanso/zedis/issues/199)) - ([90329c6](https://github.com/vicanso/zedis/commit/90329c679d147312c6a3393d9ef069a2addce4c8))
- *(settings)* Follow a language change in the Settings window's title and its lists - ([d272e39](https://github.com/vicanso/zedis/commit/d272e394b1ca724586b4113d81d51e9e3ea71c7b))
- *(status-bar, key-bar)* Fold the editor controls and drop the link label in order as the bar narrows, widen the Viewer menu, re-read encoding and heat after a write - ([df1e452](https://github.com/vicanso/zedis/commit/df1e45227657f7cbc9cef03ef506a90ec0354f82))
- *(status-bar, metrics)* Show clients as connected / blocked in both places, under one label ([#201](https://github.com/vicanso/zedis/issues/201)) - ([f5136c5](https://github.com/vicanso/zedis/commit/f5136c5dc0d10275148a9e0b0820cf88b172088b))
- *(terminal)* Put the banner's name under the logo so the smallest window does not wrap through it ([#203](https://github.com/vicanso/zedis/issues/203)) - ([c8dc963](https://github.com/vicanso/zedis/commit/c8dc96386d6bdd0f620a75da8049b036adba5231))
- *(terminal, pubsub)* Refuse SUBSCRIBE / MONITOR in the terminal and close it when Pubsub Mode opens ([#191](https://github.com/vicanso/zedis/issues/191)) - ([805d69f](https://github.com/vicanso/zedis/commit/805d69f6482ef4c4ada70de273699487e673ee4b))

### 📚 Documentation

- *(readme)* Describe the GPUI Fast build as a macOS-only trial - ([c171ba7](https://github.com/vicanso/zedis/commit/c171ba71da4b8c23787e5931ebbd9d41c744b703))
- *(signpath)* GitHub.com linked to the project and the test-signing dry run signed both architectures - ([49aa0fd](https://github.com/vicanso/zedis/commit/49aa0fd6eca6b42b2e788b78cb6c6022795cefc5))

### 🧪 Testing

- *(editor)* Cover the rename dialog's focus in a headless window, and keep test runs off the real config and keychain - ([b94f0d5](https://github.com/vicanso/zedis/commit/b94f0d590a617a872ef42d137494f8595b321878))

### ⚙️ Miscellaneous Tasks

- Update rustls - ([5e1c801](https://github.com/vicanso/zedis/commit/5e1c80162b66d2e024f3471e1b6fbe07ff69edd5))

### Build

- *(deps)* Bump protox from 0.9.1 to 0.10.0 ([#193](https://github.com/vicanso/zedis/issues/193)) - ([91bd70d](https://github.com/vicanso/zedis/commit/91bd70dab6ec75409cb8d0fc8ef411dad1543ee8))
- *(deps)* Bump russh from 0.63.3 to 0.64.1 ([#192](https://github.com/vicanso/zedis/issues/192)) - ([ea8c708](https://github.com/vicanso/zedis/commit/ea8c708480b09ec4a834d2d537df2686cecee0f1))

## [0.13.0](https://github.com/vicanso/zedis/compare/v0.12.4..v0.13.0) - 2026-10-11

### ⛰️  Features

- *(integration)* Add a Garnet smoke lane and withhold SET KEEPTTL from it - ([0a9f5ed](https://github.com/vicanso/zedis/commit/0a9f5ed6a9eb01a7110812807acd8750e0be554b))
- *(integration)* Add a Garnet smoke lane and withhold SET KEEPTTL from it - ([a77752d](https://github.com/vicanso/zedis/commit/a77752dd77302c3007fc833ab571411922276474))
- *(key-tree, editor)* Show active filters as removable chips and say when a script viewer fails (#184 #187) - ([75a4314](https://github.com/vicanso/zedis/commit/75a431480677d94de174fb35625d4230fa342743))
- *(web)* Open Settings as a dialog over the page - ([286db63](https://github.com/vicanso/zedis/commit/286db63b900487306c7ef974737125c9f384668e))
- *(web)* Hide the entries the browser build cannot serve and add Sign Out - ([cd14783](https://github.com/vicanso/zedis/commit/cd147834cd17ab002cf0a66b1be6cffc7205fbb4))

### 🐛 Bug Fixes

- *(bridge)* Close pooled connections after their idle window ([#176](https://github.com/vicanso/zedis/issues/176)) - ([1222bdf](https://github.com/vicanso/zedis/commit/1222bdf193b7e38dec44fc3f1d8bd854b35b9317))
- *(connection)* Connect to Dragonfly and name it in its own version - ([6999630](https://github.com/vicanso/zedis/commit/699963013d1c1d577530d7efc3485c4576f4d07d))
- *(dialogs)* Label non-delete confirms "Confirm" and keep the confirm open for Kill by filter and Set Stream ID - ([d55bc56](https://github.com/vicanso/zedis/commit/d55bc561bb036930c607470527d75432629f7c18))
- *(editor)* Give the key name priority in the key bar and fit the TTL field's placeholder ([#178](https://github.com/vicanso/zedis/issues/178)) - ([990d186](https://github.com/vicanso/zedis/commit/990d186cc1497e47da7e94597c50251ff0bb312d))
- *(editor)* Refresh MEMORY USAGE after a collection write ([#169](https://github.com/vicanso/zedis/issues/169)) - ([1e471ee](https://github.com/vicanso/zedis/commit/1e471ee3b0b76a3596e9e052dc2ab0f94b5784ec))
- *(editor)* Drop the previous key's payload when switching ([#166](https://github.com/vicanso/zedis/issues/166)) - ([eef1492](https://github.com/vicanso/zedis/commit/eef1492567c4e5707faf054ffd9d50ed8387299d))
- *(editor)* Close the ops form before the destructive confirm ([#164](https://github.com/vicanso/zedis/issues/164)) - ([7f594cc](https://github.com/vicanso/zedis/commit/7f594cc7752e48db09909d6cc612cecc53b10aaa))
- *(editor)* Add Remove TTL to the key-bar dropdown ([#160](https://github.com/vicanso/zedis/issues/160)) - ([c3b727c](https://github.com/vicanso/zedis/commit/c3b727c44dcab74bd0437101e7db70368f0d08ce))
- *(features)* List the limited commands first in the capabilities dialog ([#174](https://github.com/vicanso/zedis/issues/174)) - ([46c662a](https://github.com/vicanso/zedis/commit/46c662ab215341246a59108a09761132a608c890))
- *(key-tree)* Scan a regex keyword in every query mode and across the whole keyspace ([#167](https://github.com/vicanso/zedis/issues/167)) - ([3193c6d](https://github.com/vicanso/zedis/commit/3193c6da887cdd8af64b45e32820207fce52893e))
- *(key-tree)* Refresh the TTL chip when a key is selected - ([55ea547](https://github.com/vicanso/zedis/commit/55ea5474cca3796a2ee838d4a54c96666b8b0e05))
- *(key-tree)* Rescan when the keyword filter is cleared ([#165](https://github.com/vicanso/zedis/issues/165)) - ([ab477e2](https://github.com/vicanso/zedis/commit/ab477e236340cc731443eead61b396d49711a52a))
- *(key-tree, about)* Cap the TTL chip at ">99y" and copy system info in one press ([#190](https://github.com/vicanso/zedis/issues/190)) - ([d65ee9d](https://github.com/vicanso/zedis/commit/d65ee9d2ad3907932c1b91a03bfac3403cf3aedd))
- *(kv-table)* Fit columns to the table's own width and draw the copy button over the cell ([#182](https://github.com/vicanso/zedis/issues/182)) - ([96a1de0](https://github.com/vicanso/zedis/commit/96a1de06b514b1fcad89ecad91876a5a9c4337ab))
- *(kv-table)* Size the entry panel from its own pane and keep the table's naming column ([#182](https://github.com/vicanso/zedis/issues/182)) - ([c03d779](https://github.com/vicanso/zedis/commit/c03d779adafce54038f9a0006f2e2e0d8f8c0f4a))
- *(memory-analysis)* Tick count axes in whole numbers and keep the results across navigation ([#175](https://github.com/vicanso/zedis/issues/175)) - ([7265c99](https://github.com/vicanso/zedis/commit/7265c99766432ec4f1a3a9aef30d7bcfcb14077c))
- *(palette, value-search)* Leave the focus in the page after a ⌘K / ⌘P jump and keep value-search hits across navigation - ([c2b9c6a](https://github.com/vicanso/zedis/commit/c2b9c6af6515fd498843ed691cca0bb04a8b8230))
- *(server-info)* Wrap the toolbar instead of scrolling it sideways - ([63b18c8](https://github.com/vicanso/zedis/commit/63b18c8ee527c158540e5f1a9a6a12165cc60d07))
- *(settings)* Clamp key scan count to 1000–100000 ([#170](https://github.com/vicanso/zedis/issues/170)) - ([2997830](https://github.com/vicanso/zedis/commit/2997830d873fca095a7f20802b6b489f78286340))
- *(settings)* Replace the font-size slider with a NumberInput ([#163](https://github.com/vicanso/zedis/issues/163)) - ([c52b250](https://github.com/vicanso/zedis/commit/c52b250e4cbf3426a615f4eccecffd333d354c28))
- *(settings)* Export local data through a save dialog ([#161](https://github.com/vicanso/zedis/issues/161)) - ([1953894](https://github.com/vicanso/zedis/commit/1953894dc63c8cb590fe74cf92f1ea780de349bc))
- *(shortcuts)* Draw workspace tab 1–8 with one modifier name ([#172](https://github.com/vicanso/zedis/issues/172)) - ([78e4a42](https://github.com/vicanso/zedis/commit/78e4a420e9c2cc80fe4e32d537945ca9fe9b84a1))
- *(status-bar)* Count the keys the tree lists, not the keys loaded ([#189](https://github.com/vicanso/zedis/issues/189)) - ([bd85793](https://github.com/vicanso/zedis/commit/bd857939e76f291ebb5970fdd89536c57b1bc139))
- *(status-bar)* Refresh DBSIZE immediately after add/delete ([#159](https://github.com/vicanso/zedis/issues/159)) - ([ea21748](https://github.com/vicanso/zedis/commit/ea217486d94e8b66e319c923a951c4e9eb4bc0fd))
- *(stream, key-tree, editor, db)* Place a new entry by sort order, refresh the open key after a batch TTL, carry local records across a rename, name the confirm buttons (#180 #185 #186 #188) - ([55f9822](https://github.com/vicanso/zedis/commit/55f98221d850751ecf59c8b5432034b0e2df1a9e))
- *(trash)* Show a restored key in the tree and recount ([#173](https://github.com/vicanso/zedis/issues/173)) - ([1f3f63b](https://github.com/vicanso/zedis/commit/1f3f63b041f0dd6d9ef13a8015c807ff01679f89))
- *(ui)* Focus the rename field, fit tool-page tables to their width, and keep focus when overlays close - ([7d31fb0](https://github.com/vicanso/zedis/commit/7d31fb0ea5f9b72c139663044f6fe69d3ab1e461))

### 📚 Documentation

- Plain wording in both languages, renamed headings, and corrections to outdated statements - ([02afaba](https://github.com/vicanso/zedis/commit/02afaba5ee933b9a0dda9448a19793b6ab2e67b6))
- Update readme - ([cac767d](https://github.com/vicanso/zedis/commit/cac767df8fd68b0a3181bc25131d1663b2bbfecb))
- Redraw the diagram as code sharing, with the running processes outlined around the shared code - ([6f2c2ab](https://github.com/vicanso/zedis/commit/6f2c2abd46d95be3461dbb268edde2c2934d85be))
- Show the shared Redis layer in the architecture diagram and label the bridge as HTTP to RESP - ([fea5048](https://github.com/vicanso/zedis/commit/fea5048fb4cdc57facbdf3f6ec1e8f3f2fafe279))
- Slim the READMEs into a landing page and move the web guide and the Valkey matrix into docs - ([1bc9bfc](https://github.com/vicanso/zedis/commit/1bc9bfca63ddc3ceeae953f92ec1d39aa4077528))
- Update document - ([97d3cf4](https://github.com/vicanso/zedis/commit/97d3cf44f50ba4b86f2491ed70a2c94b79e8ab9b))

### ⚙️ Miscellaneous Tasks

- *(integration)* Add a Dragonfly smoke lane - ([dc8de4e](https://github.com/vicanso/zedis/commit/dc8de4ef80ec40f763c0df1cfa9e618a4f29856a))
- *(signpath)* Drop the Authenticode description and URL the open source subscription writes itself - ([43bd3dd](https://github.com/vicanso/zedis/commit/43bd3dd1f085d153bc5adb74d47a07460321fc9c))
- *(signpath)* Sign a tag only once SIGNPATH_RELEASE_SIGNING is on, and bring the runbook in line with the onboarding - ([312f7a1](https://github.com/vicanso/zedis/commit/312f7a18980e4503b23b4b67c85159fad3ffdab3))

## [0.12.4](https://github.com/vicanso/zedis/compare/v0.12.2..v0.12.4) - 2026-10-07

### ⛰️  Features

- *(ui)* Give connection cards a third row and the kv tables 30px rows - ([a1427a2](https://github.com/vicanso/zedis/commit/a1427a27e524c3babe0a63d2970403864cb24530))
- *(updater)* Show the notes of every release since the running version in the update prompt - ([6535e64](https://github.com/vicanso/zedis/commit/6535e6457ac1f85a6e1eb094f3b3d4f72df47a78))

### 🐛 Bug Fixes

- *(tray)* Inset the menu bar icon so it is 18pt tall instead of filling the bar - ([105c2fd](https://github.com/vicanso/zedis/commit/105c2fd103ea7810bb686bd2d36f03e6f52b0b27))
- *(ui)* Unique collapsed-rail labels, a quieter empty editor, compact TTL text, live timeout defaults, a scrollable shortcuts overlay, and Save as primary only when dirty - ([0744cc0](https://github.com/vicanso/zedis/commit/0744cc0fa877467e83d2184533eab0376e0b3ca3))

### 📚 Documentation

- Add an animated architecture diagram to the READMEs and the site - ([df7251d](https://github.com/vicanso/zedis/commit/df7251de8a249f02737bd4d5b887cb88ec70167a))

### ⚙️ Miscellaneous Tasks

- Version 0.12.4 - ([41e8602](https://github.com/vicanso/zedis/commit/41e8602a527f3fba16ca50b014c39c386b60c0e3))
- Version 0.12.3 - ([1ca1da6](https://github.com/vicanso/zedis/commit/1ca1da696506729cf96f68038c169d6329dbe5fa))

## [0.12.4](https://github.com/vicanso/zedis/compare/v0.12.2..v0.12.4) - 2026-10-07

### ⛰️  Features

- *(ui)* Give connection cards a third row and the kv tables 30px rows - ([a1427a2](https://github.com/vicanso/zedis/commit/a1427a27e524c3babe0a63d2970403864cb24530))
- *(updater)* Show the notes of every release since the running version in the update prompt - ([6535e64](https://github.com/vicanso/zedis/commit/6535e6457ac1f85a6e1eb094f3b3d4f72df47a78))

### 🐛 Bug Fixes

- *(tray)* Inset the menu bar icon so it is 18pt tall instead of filling the bar - ([105c2fd](https://github.com/vicanso/zedis/commit/105c2fd103ea7810bb686bd2d36f03e6f52b0b27))
- *(ui)* Unique collapsed-rail labels, a quieter empty editor, compact TTL text, live timeout defaults, a scrollable shortcuts overlay, and Save as primary only when dirty - ([0744cc0](https://github.com/vicanso/zedis/commit/0744cc0fa877467e83d2184533eab0376e0b3ca3))

### 📚 Documentation

- Add an animated architecture diagram to the READMEs and the site - ([df7251d](https://github.com/vicanso/zedis/commit/df7251de8a249f02737bd4d5b887cb88ec70167a))

### ⚙️ Miscellaneous Tasks

- Version 0.12.3 - ([1ca1da6](https://github.com/vicanso/zedis/commit/1ca1da696506729cf96f68038c169d6329dbe5fa))

## [0.12.3](https://github.com/vicanso/zedis/compare/v0.12.2..v0.12.3) - 2026-10-06

### ⛰️  Features

- *(ui)* Give connection cards a third row and the kv tables 30px rows - ([a1427a2](https://github.com/vicanso/zedis/commit/a1427a27e524c3babe0a63d2970403864cb24530))

### 🐛 Bug Fixes

- *(ui)* Unique collapsed-rail labels, a quieter empty editor, compact TTL text, live timeout defaults, a scrollable shortcuts overlay, and Save as primary only when dirty - ([0744cc0](https://github.com/vicanso/zedis/commit/0744cc0fa877467e83d2184533eab0376e0b3ca3))

### 📚 Documentation

- Add an animated architecture diagram to the READMEs and the site - ([df7251d](https://github.com/vicanso/zedis/commit/df7251de8a249f02737bd4d5b887cb88ec70167a))

## [0.12.2](https://github.com/vicanso/zedis/compare/v0.12.1..v0.12.2) - 2026-10-06

### ⛰️  Features

- *(ui)* Drop selection bars, label status bar counts, raise tag and chip contrast, tidy button variants, ellipses and time labels, and relax key tree rows to 6pt - ([b66a985](https://github.com/vicanso/zedis/commit/b66a9851e6ff12a4f7fb46f21aa1cf02618b209b))
- *(ui)* Compact connection cards and config rows, sectioned settings, native menus, bottom-right toasts, a soft-wrap cap for large values, and connections for users without INFO - ([fe7371e](https://github.com/vicanso/zedis/commit/fe7371eef657b1e7874e1ab5cf6e5e8e47fd3836))
- *(ui)* Rework confirm dialogs, the editor's link-down and large-value states, key tree and table density, and per-theme badge colors - ([d45e054](https://github.com/vicanso/zedis/commit/d45e054a47004a108d106a2f8e4b44c862c95536))
- Decode stream values, scan production in smaller pages, polish - ([d9bdb1a](https://github.com/vicanso/zedis/commit/d9bdb1a80ccc0399c6a38467d823205c044d6487))

### 🐛 Bug Fixes

- *(memory-analysis)* Wrap the toolbar and fix the doubled percent sign - ([1d87c9c](https://github.com/vicanso/zedis/commit/1d87c9ca2cd038fb8298a4ce4367741488b54a6b))
- Put the terminal behind the write lock, give every confirm a Cancel, keep the brand primary on a pinned theme - ([8e36fb5](https://github.com/vicanso/zedis/commit/8e36fb55a655da72343f3743e70405186d2d96c1))
- Open Settings from the palette and the tray; add the missing back buttons - ([ef627ff](https://github.com/vicanso/zedis/commit/ef627ff714d31de7665cd8def33f5f3df57f15ad))

### Build

- *(deps)* Bump gpui-kit to 0.7.1 (gpui-pre 0.3.8) - ([a47e33d](https://github.com/vicanso/zedis/commit/a47e33d518efe4bbc81235c891ec3c96f15eeed3))
- *(deps)* Bump tray-icon from 0.25.1 to 0.26.0 ([#157](https://github.com/vicanso/zedis/issues/157)) - ([569bb75](https://github.com/vicanso/zedis/commit/569bb758a6ed91fb84b1a11cb8c489a12580c3e8))
- *(deps)* Bump rust-i18n ([#156](https://github.com/vicanso/zedis/issues/156)) - ([a84a49a](https://github.com/vicanso/zedis/commit/a84a49aa3c79579d9a91f947f7a4f18507248ac2))
- Size-optimize the cold SSH, TLS, storage, protobuf and HTTP crates, and split the server state's task helper - ([da29c25](https://github.com/vicanso/zedis/commit/da29c253f516e54f8531434b56558769eb956f88))

## [0.12.1](https://github.com/vicanso/zedis/compare/v0.12.0..v0.12.1) - 2026-09-30

### ⛰️  Features

- *(editor)* Preview the first 256 kB of an oversized string - ([e724357](https://github.com/vicanso/zedis/commit/e7243577bf44ecebfab61a442ac2537c9e83dc99))
- *(web)* Label each command in /v1/exec for the network panel - ([aa82782](https://github.com/vicanso/zedis/commit/aa8278280006d7f05395b00e3473ce4d344e7dc1))

### 🐛 Bug Fixes

- *(ci)* A mirror-only dispatch builds nothing, and stops when cancelled - ([d14592c](https://github.com/vicanso/zedis/commit/d14592c803ab5c55632f828c81d5248971989563))
- *(key-tree)* Load more shows it is loading, and runs one round at a time - ([64205ce](https://github.com/vicanso/zedis/commit/64205ce2394cf3287b3f52c8f4462696f0e14ea8))
- *(status-bar)* Esc on the database select keeps the open database - ([eba7c8b](https://github.com/vicanso/zedis/commit/eba7c8b358bc07ff779dd0aff34bc646d4aaf69b))
- *(web)* A text input answers the Mac shortcuts on an Apple keyboard - ([f775ab0](https://github.com/vicanso/zedis/commit/f775ab0d878c0eabbd96f3d8e320960b6c008786))

### 🚜 Refactor

- *(charts)* Draw every chart with gpui-kit 0.7's chart components - ([6f9c60c](https://github.com/vicanso/zedis/commit/6f9c60c300daf05b2e5006bf03a6a226ffcf28f6))
- *(status-bar)* Group the Tools menu into submenus and leave out what the server lacks - ([3a09818](https://github.com/vicanso/zedis/commit/3a098189585dbb53ce3194943e24931efe7a5e14))

### 📚 Documentation

- Sync the changelog, glossary, security scope and contributor docs with 0.12.0 - ([4f82567](https://github.com/vicanso/zedis/commit/4f82567fc4f2c222f80f5ed4500d195f1bbcecce))
- Refresh CLAUDE.md gate counts and make MCP tool descriptions match the tools - ([3d1a321](https://github.com/vicanso/zedis/commit/3d1a32176dc2f46a3a9ff98fe3c52af7a67e4607))

## [0.12.0](https://github.com/vicanso/zedis/compare/v0.11.1..v0.12.0) - 2026-09-27

### ⛰️  Features

- *(bridge)* An AI assistant is a read-only account at the MCP door - ([b6184f6](https://github.com/vicanso/zedis/commit/b6184f6077a70deb7103e641eaa9d430f4b69af6))
- *(bridge)* A users-file entry may say which shared servers it sees, and production's writes are a window, not a switch - ([b6ea5f7](https://github.com/vicanso/zedis/commit/b6ea5f77a17df004760802441b7c18ddf097b99e))
- *(bridge)* Sign in by the identity a trusted reverse proxy asserts - ([96bfb87](https://github.com/vicanso/zedis/commit/96bfb877dd6743aff5f0316c5115777d31c354fa))
- *(bridge)* An audit log of who went through the door - ([9fc8708](https://github.com/vicanso/zedis/commit/9fc8708b6b6a83c91e4a4ba3d264e6a8a69d6702))
- *(cluster)* Redis 8.4's CLUSTER MIGRATION is the second dialect of atomic slot migration - ([291ab99](https://github.com/vicanso/zedis/commit/291ab990696d5d6112f60dc9107af2d2d56eb2d8))
- *(key-tree)* The folder-delete confirmation counts before it asks - ([fce7e66](https://github.com/vicanso/zedis/commit/fce7e667c4b2d4a39c1e6a936e39e314c2e47acd))
- *(migration)* A copy between Redis and Valkey re-creates the key where RESTORE refuses the payload - ([b1a246d](https://github.com/vicanso/zedis/commit/b1a246dc6adb3c8c7021a488c5522b508a1b314f))
- *(observability)* Valkey-search's backfill, BGSAVE CANCEL, a pause chip, average latency and pfail counts - aligned across both flavors - ([b487574](https://github.com/vicanso/zedis/commit/b487574d47b87bdc87cd4ff6ad234e01ef48c168))
- *(sidebar)* The server list marks what matters and nothing else - ([a8f6759](https://github.com/vicanso/zedis/commit/a8f6759479f6785f3663fafc4ead32f6db74290d))
- *(valkey)* SCRIPT SHOW and availability zones, lanes pinned to 8.0 / 9.0, and the three defects the pinned lanes and a real cluster turned up - ([4560808](https://github.com/vicanso/zedis/commit/4560808e6c43a89cba929d76eaa7fe48a6237b22))
- Read valkey:// and valkeys:// connection strings - ([750fa49](https://github.com/vicanso/zedis/commit/750fa4991f6ab516de6528fd0b7b3be5b57f563e))

### 🐛 Bug Fixes

- *(bridge)* Confirm every script sent to a guarded entry - ([cc999e6](https://github.com/vicanso/zedis/commit/cc999e635bb69777929526556a3a3ff4f9ec122a))
- *(cluster)* The database count and slot-migration cancel on every Redis lane - ([74cc87b](https://github.com/vicanso/zedis/commit/74cc87b5ac58facf9182022d5d2eab5f589cef06))
- *(shortcuts)* Hints show the key that is bound, not the default - ([13152be](https://github.com/vicanso/zedis/commit/13152be2eb32eac7220e57b6fa9fc319ff49cfbb))
- *(sidebar)* The database icon is back on every server row - ([899c471](https://github.com/vicanso/zedis/commit/899c47149df687f58268fc7fcfab0b1a156e2db7))
- *(ssh)* MONITOR goes through the tunnel - ([840c678](https://github.com/vicanso/zedis/commit/840c6780a607271631fc6218d7058ebf97737f52))
- *(topology)* The rebalance confirmation describes the path it will take - ([35413e1](https://github.com/vicanso/zedis/commit/35413e10fb6cc3aca18bdb2fa67151c2969199bc))
- *(web)* A dialog's answer reaches the bridge with the command it confirmed - ([79e3157](https://github.com/vicanso/zedis/commit/79e31572b42199a39100e6c4933ef3376a5bf133))
- Remaining review findings — consistency, performance, copy and hardening - ([b11d79b](https://github.com/vicanso/zedis/commit/b11d79b14967373be53202fae449b9a33ad85fb4))
- Write guards, secret handling and pub/sub routing from the review - ([5ef81b9](https://github.com/vicanso/zedis/commit/5ef81b92de56fbe692df8a27a49896196fb8a9d3))
- Data-safety, bridge and cluster fixes - ([1b05ace](https://github.com/vicanso/zedis/commit/1b05ace635d0ce6d52042bd4228b04d570f928ab))
- The key tree stops losing rows to auto-refresh, and the browser keeps its server list current - ([296d6df](https://github.com/vicanso/zedis/commit/296d6dfe4c736eebcd02eab5059c43770583585d))

### 🚜 Refactor

- *(servers)* The form's Advanced tab is connection settings, and safety gets a tab of its own - ([c4402da](https://github.com/vicanso/zedis/commit/c4402da57869237f731dd6aa5b02397d4a608dbf))

### ⚡ Performance

- *(key-tree)* The loaded keys are a persistent B-tree - ([2759f94](https://github.com/vicanso/zedis/commit/2759f94bef097059949587aae07967006ea823b7))
- *(value-diff)* Virtualize the diff and make large values diffable - ([9724656](https://github.com/vicanso/zedis/commit/9724656298f75a00d2ba83b1ec59926092e0cf1b))
- *(views)* Stop copying whole tables on every repaint - ([dc66c85](https://github.com/vicanso/zedis/commit/dc66c8574e8d4e9b1f9a176bbc72988dcd6adf69))

### ⚙️ Miscellaneous Tasks

- *(release)* Version 0.12.0 - ([95356b2](https://github.com/vicanso/zedis/commit/95356b236a17d3245248463184f7f201a37586df))

## [0.11.1](https://github.com/vicanso/zedis/compare/v0.11.0..v0.11.1) - 2026-09-22

### ⛰️  Features

- *(web)* Fetch locales, fonts and command docs over HTTP, and cache-bust them - ([f09b46a](https://github.com/vicanso/zedis/commit/f09b46a9fb816de83e3810722d50d53258febc4e))

### 🐛 Bug Fixes

- *(search)* A KNN query is only in distance order if it asks - ([daae18f](https://github.com/vicanso/zedis/commit/daae18fbf0ebd643491c9bb2cc980b6318d96a73))
- *(ui)* A form's focus follows its tabs, so Escape still closes the dialog - ([8cbe4a4](https://github.com/vicanso/zedis/commit/8cbe4a4ea199c156222a264b51844a494e62c4ec))
- *(web)* The title bar's app mark stops sitting 26px from the edge - ([a5ca272](https://github.com/vicanso/zedis/commit/a5ca2727af0b9276fda27d24026f4e6d170709dd))
- *(web)* The connection list repaints itself, and Home moves to the title bar - ([4d6646b](https://github.com/vicanso/zedis/commit/4d6646b975570d94ebadd02868f3ee262d164058))

### 📚 Documentation

- Update readme - ([37276c5](https://github.com/vicanso/zedis/commit/37276c5fa6edef435f01abbee4315bf732e5f906))

### ⚙️ Miscellaneous Tasks

- *(web)* Refresh the inlined asset revisions - ([989cfb2](https://github.com/vicanso/zedis/commit/989cfb245d06c4ba4a5f72f5fea845dda02d5bc1))
- Update dependencies - ([41eec84](https://github.com/vicanso/zedis/commit/41eec84d709f36b914fa0440b83b64585e1f44ba))

### Build

- *(deps)* Bump tray-icon from 0.24.2 to 0.25.1 ([#152](https://github.com/vicanso/zedis/issues/152)) - ([8b5d8c9](https://github.com/vicanso/zedis/commit/8b5d8c99499322df15fd186a5d3123f655698143))
- *(web)* Keep the page's built asset map out of commits - ([205d039](https://github.com/vicanso/zedis/commit/205d039312d47fa68076ae51fbf40823d8d1a9dc))

## [0.11.0](https://github.com/vicanso/zedis/compare/v0.10.0..v0.11.0) - 2026-09-20

### ⛰️  Features

- *(bridge)* Mount the page and the API under a base path - ([0fef5ec](https://github.com/vicanso/zedis/commit/0fef5ec8c1a5e961c5f2f0bd988434e871011555))
- *(editor)* Text / Tree switch for JSON elements in collection panels ([#141](https://github.com/vicanso/zedis/issues/141)) - ([feebdbe](https://github.com/vicanso/zedis/commit/feebdbe49fae50e50c78ef3e6d2d7ea862e0372b))
- *(update)* A second address for every update request - ([a7e1272](https://github.com/vicanso/zedis/commit/a7e1272c16dfe5e0df415ffea2d521dd89f2b4cf))

### 🐛 Bug Fixes

- *(ci)* Keep the nightly release when only the web image is built - ([3c7edd9](https://github.com/vicanso/zedis/commit/3c7edd975a880e5b8b6eecb9926c018f4c105b18))
- *(ci)* Restore contents: write on the Windows publish job - ([1830df1](https://github.com/vicanso/zedis/commit/1830df1eba01874a67605ed03d72e1549473266a))
- *(editor)* Show the full image without cropping or upscaling ([#147](https://github.com/vicanso/zedis/issues/147)) - ([e90a178](https://github.com/vicanso/zedis/commit/e90a178fc010e2827b8c24222d6ac271ab9da3e0))
- *(editor)* Keep the line-number gutter and fonts steady on gpui-kit 0.6.1 - ([15cef64](https://github.com/vicanso/zedis/commit/15cef6406d4c171a5b652a58999682f59ec8d0c1))
- *(key-tree)* Stop the tree blanking on refresh and going stale behind it - ([74159d3](https://github.com/vicanso/zedis/commit/74159d3cedf35c9243d3534f5cdb30ca40ef1e3f))
- *(ssh)* Negotiate the RSA signature algorithm for key-file authentication ([#146](https://github.com/vicanso/zedis/issues/146)) - ([7637ed8](https://github.com/vicanso/zedis/commit/7637ed84db1f5b31517d5da821e1f35f7655e17e))
- *(timeseries)* A window's buckets align to the window, not to the epoch - ([ea3005c](https://github.com/vicanso/zedis/commit/ea3005cd1c7f2be16a8c5039d514104752432808))
- Withhold CLIENT NO-TOUCH from the Redis versions it crashes - ([d83e069](https://github.com/vicanso/zedis/commit/d83e069ff781fccf54ce355e48bc017627dd4ae5))
- An operation's future no longer carries its connection chain - ([e01ef64](https://github.com/vicanso/zedis/commit/e01ef649fb6cbc8e613d857ca1f0659ea8f0a00f))
- Rustls tls handshake ([#145](https://github.com/vicanso/zedis/issues/145)) - ([e9f730c](https://github.com/vicanso/zedis/commit/e9f730c21e0bb4dca659a17d8a3a3d705ef42ca5))

### 🚜 Refactor

- No file in the GUI crate speaks Redis (ADR 10) - ([79b55b0](https://github.com/vicanso/zedis/commit/79b55b0ca70f05917b192f21c21b6574e8423bf9))
- Views no longer speak Redis (ADR 10) - ([6b0b92a](https://github.com/vicanso/zedis/commit/6b0b92aa641f89cc10798f8c4006249616d87b69))
- Split the largest files, fold the target gates, pace the web build - ([7e929c0](https://github.com/vicanso/zedis/commit/7e929c045be413a967443b229fc20e9f624a7d42))

### 📚 Documentation

- Desktop-first layering rules for the two-target codebase - ([c33a928](https://github.com/vicanso/zedis/commit/c33a9280b25536f9c8d158ccd0c729251a102ba1))

### ⚡ Performance

- *(web)* Stop doing in a browser tab what only a desktop app should - ([363bc08](https://github.com/vicanso/zedis/commit/363bc084e66e11374181fd17621878204943972a))
- Halve the heartbeat's commands, stretch it for large clusters, relax it when nobody is looking - ([cd1a75f](https://github.com/vicanso/zedis/commit/cd1a75f769009977cfc6db726b8c6a2d6276f7b9))

### 🧪 Testing

- A command newer than the oldest tested server must name its gate - ([2feff5d](https://github.com/vicanso/zedis/commit/2feff5d698d4a32fd03dfc8db74e9168c55edf7f))

### ⚙️ Miscellaneous Tasks

- *(ci)* A script for triggering the nightly by hand - ([19cb2e6](https://github.com/vicanso/zedis/commit/19cb2e6e10e496456177a616206c6fbd69c4ce54))
- Close the browser build's CI gap and the loose ends around it - ([19dcc66](https://github.com/vicanso/zedis/commit/19dcc66a7698358d8484fe4175b8bfc78699a0d1))
- Version 0.11.0 - ([16270b5](https://github.com/vicanso/zedis/commit/16270b5d35df0c5c026288042537a06e2c492643))

### Build

- *(deps)* Gpui-kit 0.6.4, and raise the floors to what already ships - ([4346882](https://github.com/vicanso/zedis/commit/4346882d453f0be1dac294fcb37601a962633e90))
- *(deps)* Bump the minor-and-patch group with 2 updates ([#150](https://github.com/vicanso/zedis/issues/150)) - ([d4bc6dd](https://github.com/vicanso/zedis/commit/d4bc6ddedc33dbad240cec27961fc1308a6776b3))
- *(deps)* Bump tray-icon from 0.24.2 to 0.25.1 ([#151](https://github.com/vicanso/zedis/issues/151)) - ([679170b](https://github.com/vicanso/zedis/commit/679170bb41196626de8c557832ed007ad36cf11f))
- *(deps)* Bump gpui-kit from 0.6.0 to 0.6.1 in the gpui group ([#143](https://github.com/vicanso/zedis/issues/143)) - ([38d0ff5](https://github.com/vicanso/zedis/commit/38d0ff540bd9a8059ee10205e6ac391199e10a1e))
- *(deps)* Bump the minor-and-patch group with 11 updates ([#144](https://github.com/vicanso/zedis/issues/144)) - ([0af2c8b](https://github.com/vicanso/zedis/commit/0af2c8b9d9405003a39eceec62d7440f60a9a241))
- *(deps)* Bump signpath/github-action-submit-signing-request ([#142](https://github.com/vicanso/zedis/issues/142)) - ([4d1b3d0](https://github.com/vicanso/zedis/commit/4d1b3d00b85a5aa897404eabf7531173022ac547))
- Make lint checks formatting, because CI does - ([1f9a26f](https://github.com/vicanso/zedis/commit/1f9a26fe10dc304446bb5b00293558de60000261))


## [0.10.0](https://github.com/vicanso/zedis/compare/v0.9.0..v0.10.0) - 2026-09-12

### ⛰️  Features

- *(acl)* Security log, dry-run tester, GENPASS and aclfile save/load - ([cc0ee6c](https://github.com/vicanso/zedis/commit/cc0ee6c86e2d0820528bfeffaac9e159b6456e3b))
- *(cluster)* Slot repairs, Valkey 9 atomic migration, and rebalance - ([2070be9](https://github.com/vicanso/zedis/commit/2070be9dcf0db661fccb1ed7f9962139d60599e4))
- *(config)* CONFIG REWRITE, so an edit survives a restart - ([8ecf19f](https://github.com/vicanso/zedis/commit/8ecf19f25c0cdcf34822261d872eb32dbaaeeb1a))
- *(editor)* Decode Hash/List/Set/ZSet elements like strings, editing their stored bytes ([#141](https://github.com/vicanso/zedis/issues/141)) - ([93596f9](https://github.com/vicanso/zedis/commit/93596f920c8998f7a1aa67d08db89c5ea30b001a))
- *(editor)* JSON tree view, path-level JSON.* ops, and validation with format & minify before save - ([eb5b758](https://github.com/vicanso/zedis/commit/eb5b758df988f2b8a7ac3e4eaea3d3a421d50288))
- *(editor)* Find & replace, a collection change log, and bounded key histories - ([f7ca4e9](https://github.com/vicanso/zedis/commit/f7ca4e9a91c74deb2ce83175af274a4e8269dd8c))
- *(editor)* TimeSeries writes and explorer, Geo/HLL/Bitmap writes, stream admin - ([5e553ab](https://github.com/vicanso/zedis/commit/5e553ab15ed67bbbb60679d70cf4582ed1b4c5b3))
- *(editor)* TimeSeries, Geo, HLL and Bitmap writes, plus stream admin - ([b0455d9](https://github.com/vicanso/zedis/commit/b0455d965c9ef242c76f091d646412d4873edc6b))
- *(editor)* Multi-select delete, type-native ops, and a ZSet score filter - ([c992a23](https://github.com/vicanso/zedis/commit/c992a23e2d48ccf0bd803d42ac834cd5d38f9218))
- *(editor)* Storage encoding chip and an absolute expiry picker - ([0c0f47c](https://github.com/vicanso/zedis/commit/0c0f47c27bcb728d6a598732851ad471637be170))
- *(key-tree)* Sort, flat list, regex keyword and Shift range select - ([b321dc3](https://github.com/vicanso/zedis/commit/b321dc3730e21e54f32578e124929c5dabfa3807))
- *(memory)* Type/encoding shares, module type names, prefix drill-down - ([88bc7c3](https://github.com/vicanso/zedis/commit/88bc7c3ba1f1147dd5b047315f2c093e3cfe6c9e))
- *(metrics)* MEMORY/LATENCY DOCTOR, CSV export, and paired net/client charts - ([cb5371c](https://github.com/vicanso/zedis/commit/cb5371c52f9ee556eccb677ce4e1966c5859a232))
- *(migration)* Copy keys server-to-server through DUMP/RESTORE and compare a prefix across two databases - ([d756dbc](https://github.com/vicanso/zedis/commit/d756dbc4e0741d549e878db53b4f6cd061d327db))
- *(pubsub)* Browse active channels and export received messages - ([c37a72c](https://github.com/vicanso/zedis/commit/c37a72cb090f5ee3e0f9421d92a2e1856dc96b7a))
- *(release)* Authenticode-sign the Windows exe and MSI through SignPath - ([4ff4db9](https://github.com/vicanso/zedis/commit/4ff4db96ec7e715351f0d208c5fc59a2df0c6e7d))
- *(search)* Index size, TAG values, and SPELLCHECK suggestions - ([9c8ff71](https://github.com/vicanso/zedis/commit/9c8ff71700b8cd662eaa83e85e0ac862e0a14be8))
- *(slowlog)* Valkey 8.1 COMMANDLOG — large-request and large-reply logs - ([3d8b52d](https://github.com/vicanso/zedis/commit/3d8b52dc698acaa0e6af09145f435460e14eed94))
- *(topology)* Standalone replication — REPLICAOF and FAILOVER - ([1f88467](https://github.com/vicanso/zedis/commit/1f88467246a8851425473491b0cf2cb3a1717b5f))
- Keepalive for dedicated links, Pub/Sub status line, server clone and sort - ([7517ce5](https://github.com/vicanso/zedis/commit/7517ce5e2759bc1adf9d3719d797e026f8eedf65))

### 🐛 Bug Fixes

- *(geo)* Send GEODIST's unit lowercase — Redis 6.2 rejects M - ([4f850f5](https://github.com/vicanso/zedis/commit/4f850f54416be42fbf06277a009335b52c9ccb2e))
- *(key-tree)* Make the multi-selection visible and reversible - ([2a3ffa2](https://github.com/vicanso/zedis/commit/2a3ffa232a8008f906cd980998c53928f46f3fb2))
- *(persistence)* Confirm BGSAVE with Run BGSAVE, not Delete ([#140](https://github.com/vicanso/zedis/issues/140)) - ([6f05ba1](https://github.com/vicanso/zedis/commit/6f05ba1820ed9782f7820785c20ff70a72144d49))

### 🚜 Refactor

- *(key-tree)* Move key segmentation into zedis-core and bench it - ([cedc7fa](https://github.com/vicanso/zedis/commit/cedc7fa1107f137981d3656c67c49b8128d9768a))

### 📚 Documentation

- Pin the site and SECURITY.md to 0.9.0 - ([cd5105c](https://github.com/vicanso/zedis/commit/cd5105c892dfb2fb76299a2fe6274ad690c51020))

### 🧪 Testing

- *(live)* MTLS, credentialed sentinel and cluster, and an SSH tunnel - ([1ef0760](https://github.com/vicanso/zedis/commit/1ef0760a7742da867d77c7f2fdbfa4f780d56465))
- *(live)* MTLS, credentialed sentinel and cluster, and an SSH tunnel - ([9b17c47](https://github.com/vicanso/zedis/commit/9b17c47184a11b9a78a6f9323acbb0ce097ca975))
- *(live)* MTLS, credentialed sentinel and cluster, and an SSH tunnel - ([197ff38](https://github.com/vicanso/zedis/commit/197ff38df94f93016bccd697c505289d17c23e08))

### ⚙️ Miscellaneous Tasks

- Bump the pinned toolchain to 1.98.1 - ([f1a5af4](https://github.com/vicanso/zedis/commit/f1a5af4c7c10fe082c9df8d658eaa4504f945710))

### Build

- *(deps)* Bump toml in the minor-and-patch group ([#139](https://github.com/vicanso/zedis/issues/139)) - ([96e6a1a](https://github.com/vicanso/zedis/commit/96e6a1a142be9245f77a4e2f41b964f59a0fc7cc))

## [0.9.0](https://github.com/vicanso/zedis/compare/v0.8.3..v0.9.0) - 2026-09-05

### ⛰️  Features

- *(acl)* V2 selectors parsed, shown, and editable — groups tokenize whole, clearselectors keeps saves idempotent - ([d3e1045](https://github.com/vicanso/zedis/commit/d3e1045631e97c21c2b483cb4f9117bb77786045))
- *(app)* Nightly channel, single instance, redis:// links, custom keybindings, zoom, backup, date/time prefs - ([1fbc24c](https://github.com/vicanso/zedis/commit/1fbc24cbee0392da20933609941201933aea0cbc))
- *(clients)* User / library / buffer / memory columns, CLIENT PAUSE, and CLIENT KILL by filter - ([39bf6f2](https://github.com/vicanso/zedis/commit/39bf6f2f32ec686cef5b6ff008249070c7d15490))
- *(config)* Lrm eviction policies in the maxmemory-policy picker, gated on Redis 8.6 - ([0c6a72b](https://github.com/vicanso/zedis/commit/0c6a72b93935309d356d90ab1a82e069561687db))
- *(editor)* Module types without a viewer show their DUMP bytes instead of "unsupported key type" - ([3a13283](https://github.com/vicanso/zedis/commit/3a132834d4c832c535eb1763b792597a056d3491))
- *(editor)* String saves are compare-and-set — SET IFEQ refuses to clobber a concurrent write (Redis 8.4+ / Valkey 8.1+) - ([40074aa](https://github.com/vicanso/zedis/commit/40074aa677ad536e54f6c083f81be1c36fa8a4eb))
- *(hash)* Atomic HSETEX field writes on 8.0+, HSET+HEXPIRE fallback elsewhere - ([98932f1](https://github.com/vicanso/zedis/commit/98932f18d36a84f92ebe936586f324e8f2bfe42d))
- *(key-tree)* Batch TTL takes an EXPIRE condition — NX/XX/GT/LT radios on 7.0+, per-key replies drive the cache and an applied/skipped toast - ([c06c8fc](https://github.com/vicanso/zedis/commit/c06c8fca2d124a76d8a80f3c5b0dbc8afc431215))
- *(observability)* HOTKEYS panel, hot-slots table, and the INFO keysizes histogram - ([58b1137](https://github.com/vicanso/zedis/commit/58b1137795ed16a248f18cf79e096e3a8b019fd4))
- *(rdb)* 8.8 array and 8.10 compact-hash encodings, with an 8.10.1 fixture - ([53c7021](https://github.com/vicanso/zedis/commit/53c70216d71d0fdc7657c14166e400b5b003e54d))
- *(scripts)* SCRIPT KILL / FUNCTION KILL for a server stuck in a runaway script - ([f9cd073](https://github.com/vicanso/zedis/commit/f9cd073049c8d37bdbaa91eb95c9def1fce3152a))
- *(scripts)* Read-only EVALSHA_RO runs, same toggle as FCALL_RO - ([821cbd1](https://github.com/vicanso/zedis/commit/821cbd1129213e808145e6d9a566409270a97cb1))
- *(search)* Bind $name PARAMS with vector encoding so KNN queries run from the panel - ([4e53e6f](https://github.com/vicanso/zedis/commit/4e53e6fcdda084c6f62dfbec6df5e75f8988d138))
- *(sentinel)* MONITOR / SET / CKQUORUM / FLUSHCONFIG, master parameters, and multi-master entries - ([db07efc](https://github.com/vicanso/zedis/commit/db07efc21c4993bf2afc3d5182fba8eec8f00fd9))
- *(stream)* Release pending entries with XNACK and create consumers from the group row - ([0211273](https://github.com/vicanso/zedis/commit/0211273f3ff8046ae0b41df4acb9a781eb46c442))
- *(stream)* One-step XACKDEL, trim reference policies, and the IDMP producer card (Redis 8.2–8.6) - ([e6c3886](https://github.com/vicanso/zedis/commit/e6c38863c6eda159196c45fde21e54a8ac112d08))
- *(terminal)* Text / table / JSON replies, MULTI and batch layout, output save, selectable pane - ([a1ea097](https://github.com/vicanso/zedis/commit/a1ea097676a2932f2072652be1ddff15e7fc50bc))
- *(vector-set)* Filtered KNN (FILTER / FILTER-EF), WITHATTRIBS rows, and VEMB display - ([98fc938](https://github.com/vicanso/zedis/commit/98fc9384e7ddd714d005a44f92a345e6f43e876f))
- *(viewer)* Decode Java / pickle / BSON, JWT, PHP serialize, URL and Base64 - ([8da38f3](https://github.com/vicanso/zedis/commit/8da38f3cf3e0de82244adfd41486d02540915ff2))
- Sentinel credentials, IPv6 literals, ZSet score order, OS-language clamp, six locales completed - ([3268f94](https://github.com/vicanso/zedis/commit/3268f94867eb73d32104a87a0a5f3fc45c986b6b))

### 🐛 Bug Fixes

- *(connection)* CLIENT KILL MAXAGE floor is Redis 7.4 / Valkey 8.0; steady the cluster DBSIZE check - ([ffab416](https://github.com/vicanso/zedis/commit/ffab4162004d0dc51a9e477b290b391023d063ac))
- *(connection)* Dedicated terminal connection, no-op read-only probe, Redis Insight clusters import as clusters - ([9a30a52](https://github.com/vicanso/zedis/commit/9a30a52527f095f6356d4df4b6f24f01ad9b7550))
- *(delete)* Fall back to DEL for bulk deletes on servers without UNLINK ([#131](https://github.com/vicanso/zedis/issues/131)) - ([ba4ee6e](https://github.com/vicanso/zedis/commit/ba4ee6ee488af12d039dd7eb61aa1655ef53a125))
- *(editor)* JSONPath bar — fold gutter off, line centered; 10px inset needs upstream - ([9fed8e3](https://github.com/vicanso/zedis/commit/9fed8e3a030209806f0cd33bb01546e5ba76a741))
- *(heartbeat)* Back off while the server is unreachable, one attempt at a time - ([22c8991](https://github.com/vicanso/zedis/commit/22c8991c78512c096a8323e0592beebfaa7e1a9e))
- *(notify)* Connection-restored toast gets a title and the server name; empty titles filtered - ([c7a08a2](https://github.com/vicanso/zedis/commit/c7a08a2bb744a9cb79221566252e8960569aadca))
- *(status-bar)* Take the key total from a routed DBSIZE, not a per-master sum - ([9c966b6](https://github.com/vicanso/zedis/commit/9c966b66c31ae5ad5902cdf19c8862cd91886528))
- *(status-bar)* One product line in the nodes tooltip — a Valkey version is no longer labeled Redis - ([de8cd49](https://github.com/vicanso/zedis/commit/de8cd495d074a6ae67a601644b702ac8e1acbcc6))

### 🚜 Refactor

- One text table for the observability panels, main.rs split, logged fallbacks, ADRs and CONTEXT.md - ([04fd1e0](https://github.com/vicanso/zedis/commit/04fd1e0ed9bab63beff152a23d733b3133427189))

### 🧪 Testing

- *(live)* Ignore the throwaway sentinel master when listing masters - ([231c95b](https://github.com/vicanso/zedis/commit/231c95b1c265ac525f890d1ad80f662147386f46))
- *(live)* Grant SELECT by name to the read-only ACL users (Redis 6.2) - ([0415043](https://github.com/vicanso/zedis/commit/0415043f704a0c77c5170fd44fc90a2689d98a2d))

### ⚙️ Miscellaneous Tasks

- *(deps)* Gate PRs with cargo-deny, add Dependabot, scope "unmaintained" to direct deps - ([f149cd3](https://github.com/vicanso/zedis/commit/f149cd3af76af33b715bebef31e0362ef3900efa))

### Build

- *(deps)* Move the build-dependency toml onto the workspace version - ([7dbd6e7](https://github.com/vicanso/zedis/commit/7dbd6e72446874fd43cd7f572979fec0d206ba6a))
- *(deps)* Bump toml from 0.9.12+spec-1.1.0 to 1.1.4+spec-1.1.0 ([#138](https://github.com/vicanso/zedis/issues/138)) - ([6a198a7](https://github.com/vicanso/zedis/commit/6a198a73f6abf03791de4a575b07ab97679a423b))
- *(deps)* Bump actions/stale from 10 to 11 ([#133](https://github.com/vicanso/zedis/issues/133)) - ([29392d1](https://github.com/vicanso/zedis/commit/29392d17933352de270249a6e3864c7868e22201))
- *(deps)* Bump softprops/action-gh-release from 2 to 3 ([#132](https://github.com/vicanso/zedis/issues/132)) - ([907b24d](https://github.com/vicanso/zedis/commit/907b24d47d31ae709bc7f078989721fa5d28d24e))
- *(deps)* Bump actions/upload-artifact from 4 to 7 ([#134](https://github.com/vicanso/zedis/issues/134)) - ([2c31dae](https://github.com/vicanso/zedis/commit/2c31daeebdeeeaa723fec82c6348327de00ebd64))
- *(deps)* Bump the minor-and-patch group with 9 updates ([#137](https://github.com/vicanso/zedis/issues/137)) - ([8fc724c](https://github.com/vicanso/zedis/commit/8fc724c16a25a33c93e4a2a6a829d3b33282c9f1))
- *(deps)* Bump actions/download-artifact from 4 to 8 ([#135](https://github.com/vicanso/zedis/issues/135)) - ([54508d3](https://github.com/vicanso/zedis/commit/54508d3947a5a99deadb27b64cf2162fdc4dca65))
- *(deps)* Bump actions/setup-node from 6 to 7 ([#136](https://github.com/vicanso/zedis/issues/136)) - ([9e13023](https://github.com/vicanso/zedis/commit/9e13023dfebe0442a07c3c7a91c47e75aa7ab2da))
- *(deps)* Move to gpui-kit 0.6.0 and vendor its agent skills - ([ad219ee](https://github.com/vicanso/zedis/commit/ad219ee344609f7c76a3f4228b794119779ebc0f))

## [0.8.3](https://github.com/vicanso/zedis/compare/v0.8.2..v0.8.3) - 2026-08-30

### ⛰️  Features

- *(probabilistic)* A probe box — query membership / counts / CDF, add items - ([5511109](https://github.com/vicanso/zedis/commit/55111097d05b2fe6d0bef57808ddb6373b8183a4))
- *(update)* MacOS installs in place — one click restarts into the new version - ([f52ba5b](https://github.com/vicanso/zedis/commit/f52ba5bbe6cb5f16f49e2c661f6dcadfefac82d3))
- *(vector-set)* Attributes shown and editable, elements removable, lists grow on demand - ([3885b75](https://github.com/vicanso/zedis/commit/3885b75680a780dbcf4134a03096741c48b83096))
- *(vector-set)* The KNN list and the sample grow on demand - ([eb31a3b](https://github.com/vicanso/zedis/commit/eb31a3bf209eaea6778b5b52ca2584a56799848c))

### 🐛 Bug Fixes

- *(key-tree)* The TTL chip climbs to weeks and years instead of lying at 99d - ([4c9e397](https://github.com/vicanso/zedis/commit/4c9e39750b5977aa9df5a8f3837aed73e4132d53))
- *(lint)* Delivery::Replaced is macOS-only — compile it out elsewhere - ([7b3bca7](https://github.com/vicanso/zedis/commit/7b3bca711a57d921829d6d7f53d8be24302ffe5d))

### ⚡ Performance

- *(key-tree)* Sort the snapshot once per key-set change, not per rebuild - ([5d5313d](https://github.com/vicanso/zedis/commit/5d5313d736efdab05c5936ef285dd8c2245693f6))

## [0.8.2](https://github.com/vicanso/zedis/compare/v0.8.1..v0.8.2) - 2026-08-29

### ⛰️  Features

- *(clients)* CLIENT UNPAUSE, NO-EVICT / NO-TOUCH on Zedis's own connections - ([abb3e61](https://github.com/vicanso/zedis/commit/abb3e615f9ddc3246e5b46639bb00ef134459c18))
- *(key-tree)* The type filter now covers module types - ([c7cfa33](https://github.com/vicanso/zedis/commit/c7cfa33a03f76e17d0fe2ac2cfa0b9f80db61f50))
- *(migration)* Import readable JSON/CSV exports - ([93da0b4](https://github.com/vicanso/zedis/commit/93da0b44394a526e9ddc6bff3a8fbdb91659fd53))
- *(search)* FT.EXPLAIN / FT.PROFILE plans and aggregate result paging - ([72ad0a9](https://github.com/vicanso/zedis/commit/72ad0a9a2be60651cb93c16366b7716834d6822a))
- *(storage)* Survive damaged config/DB files and record crashes - ([42a1a91](https://github.com/vicanso/zedis/commit/42a1a9187dcef06bfe35644b7081759e3d046320))
- *(storage)* Survive damaged config/DB files and record crashes - ([6766182](https://github.com/vicanso/zedis/commit/67661827c7b88735b3906050161a505720e5260a))
- *(stream)* XACK / XCLAIM / XAUTOCLAIM / XTRIM and paged XPENDING - ([13dec13](https://github.com/vicanso/zedis/commit/13dec13b708c46e4e293f1786140406b526d91be))
- *(value-search)* Scan cap, time budget and match cap become settings - ([302c358](https://github.com/vicanso/zedis/commit/302c358cbbc9f3162855e716d4502eac93001d82))
- No-SCAN key-tree banner, capped readable export, locale hygiene gate - ([926e63e](https://github.com/vicanso/zedis/commit/926e63ea6a4aab775458f4abf191eb03f591c8af))
- Config upgrade fixtures, link/failover resilience, diagnostics bundle - ([3de4f90](https://github.com/vicanso/zedis/commit/3de4f901959fbf22d527295ab8c7e35b19128138))

### 🐛 Bug Fixes

- *(deps)* Decode LZ4 values with the safe decoder - ([1aa487a](https://github.com/vicanso/zedis/commit/1aa487a2f231646afc1cd350419dcd0a1228efc1))
- *(geo-map)* Sample large sets with ZRANDMEMBER, not the lowest-geohash corner - ([3ddf734](https://github.com/vicanso/zedis/commit/3ddf73499c36787735e0b28a9a65d7d30ca1c1dd))
- *(lint)* Cfg-gate the tray- and ssh-agent-only items platform clippy flagged - ([d122dda](https://github.com/vicanso/zedis/commit/d122ddacf5ad18d1b92a873f0fa60ca759aeab06))
- *(lint)* Cfg-gate the tray-only helpers Linux clippy flagged as dead - ([aab9668](https://github.com/vicanso/zedis/commit/aab9668f5701e3ba4512ba265197d6de59d6ef31))
- *(lint)* Cfg-gate the tray-only helpers Linux clippy flagged as dead - ([c780785](https://github.com/vicanso/zedis/commit/c78078516646209ee154d1f835aaf2d0e6e77653))
- *(security)* A key name can no longer become a shell command - ([1769c60](https://github.com/vicanso/zedis/commit/1769c60273b55438984a84e23eea13d1fbb070df))
- *(state)* Quitting no longer drops a preference change - ([ec8e327](https://github.com/vicanso/zedis/commit/ec8e327f307b5e76c80ce4d234d175140d6228b0))
- *(status-bar)* The key total no longer freezes at the connect-time snapshot - ([7971a61](https://github.com/vicanso/zedis/commit/7971a61f990a62700f11347958a6d9bfeca3b1ac))
- *(storage)* A version bump can no longer delete the local library - ([6c584cf](https://github.com/vicanso/zedis/commit/6c584cf262d9017e41f90c23152d4b03c418743a))

### 📚 Documentation

- Reconcile README, FEATURES and the site with the source - ([519e1ca](https://github.com/vicanso/zedis/commit/519e1ca54a91dde4d35bee88e2bcb8abac831c3f))

### 🧪 Testing

- Criterion hot-path benches, clippy + tests on Linux/Windows CI - ([e4354ef](https://github.com/vicanso/zedis/commit/e4354ef79e99c6abac228df0c878a991a4aa46a9))
- Live Redis integration suite and hard smoke gates on Linux/Windows - ([681153d](https://github.com/vicanso/zedis/commit/681153d0aecdd4755cf04f21d4002135f937369a))

### ⚙️ Miscellaneous Tasks

- Pin the toolchain, gate the published MSRV (now 1.96), weekly udeps - ([eec36a1](https://github.com/vicanso/zedis/commit/eec36a1d45c6efc45a25b51012613184a7adcf7c))

## [0.8.1](https://github.com/vicanso/zedis/compare/v0.8.0..v0.8.1) - 2026-08-22

### ⛰️  Features

- *(tools)* Flush the current or every database from the Tools menu ([#129](https://github.com/vicanso/zedis/issues/129)) - ([2007f38](https://github.com/vicanso/zedis/commit/2007f383a471f9e87fa3ae2af270ac12da23d544))

### 🐛 Bug Fixes

- *(key-tree)* Keep timestamps whole instead of folding folder chains ([#127](https://github.com/vicanso/zedis/issues/127)) - ([c7b8f0e](https://github.com/vicanso/zedis/commit/c7b8f0e5f9dc3eb5d90ddf669142104b252f82b4))
- *(key-tree)* Fold single-child folder chains into one row ([#127](https://github.com/vicanso/zedis/issues/127)) - ([28d12eb](https://github.com/vicanso/zedis/commit/28d12ebb2aaced5ee196168c87cf87c9abf3b811))
- RUSTSEC-2026-0258: h2 unbounded empty DATA frames ([#128](https://github.com/vicanso/zedis/issues/128)) - ([4185bda](https://github.com/vicanso/zedis/commit/4185bdaf2bebb09868b34765112e94c161f5376d))

### ⚙️ Miscellaneous Tasks

- Bump the pinned toolchain to Rust 1.98.0 - ([d3861bd](https://github.com/vicanso/zedis/commit/d3861bd29434e3d555b4e2048edca9789c25ca63))

## [0.8.0](https://github.com/vicanso/zedis/compare/v0.7.0..v0.8.0) - 2026-08-12

### ⛰️  Features

- *(onboarding)* First-launch welcome card and one-time feature hints - ([256edbd](https://github.com/vicanso/zedis/commit/256edbd70e6cc6c4e5bd11e69ac68168b6ce5b50))
- *(script-editor)* Starter template chips for the shell-command field - ([6426a57](https://github.com/vicanso/zedis/commit/6426a5723c5a4b226ccd0456f71fb60e48449d5c))
- *(servers)* Pin the database a server connects to ([#126](https://github.com/vicanso/zedis/issues/126)) - ([19ef372](https://github.com/vicanso/zedis/commit/19ef3729e41aeb1f5e08d0bcaffd967d3044adfe))
- *(terminal)* Link each command suggestion to its redis.io docs page - ([d9f537e](https://github.com/vicanso/zedis/commit/d9f537e38c9b1f139228e103a260d660986ee14e))

### 🐛 Bug Fixes

- *(settings)* Let the proxy field type through intermediate URI states ([#122](https://github.com/vicanso/zedis/issues/122)) - ([a8d32e0](https://github.com/vicanso/zedis/commit/a8d32e05dba302055382dfdf5678c78259c8ef9d))
- *(update)* Stop the window-bounds save from reverting last_update_check - ([afaa4ce](https://github.com/vicanso/zedis/commit/afaa4ce141139b884c21a91650da21a93d2cfe06))

### 📚 Documentation

- *(site)* Refresh landing pages for conversion and SEO - ([f9042cc](https://github.com/vicanso/zedis/commit/f9042cca6c4471ad7ed45afb3ee44e6f434b8db4))

### ⚙️ Miscellaneous Tasks

- *(publish)* Sweep stray nightly drafts and lock packaging-tool installs - ([f434f78](https://github.com/vicanso/zedis/commit/f434f780522c2f9ff2dc0853db2222abb2232908))
- *(security)* Patch event-listener and document rustybuzz advisory - ([df2d7dd](https://github.com/vicanso/zedis/commit/df2d7ddb68ac7254b57b7c1df453dd4aaf1d52cf))

## [0.7.0](https://github.com/vicanso/zedis/compare/v0.6.6..v0.7.0) - 2026-08-05

### ⛰️  Features

- *(info)* Add a raw INFO browser panel with filtering and per-node view - ([1449133](https://github.com/vicanso/zedis/commit/1449133f16bd3f76100671c0f18b8af7099a00eb))
- *(keys)* Add a Tools-menu export entry and prefix filter, drop the keys-only CSV export - ([9a99444](https://github.com/vicanso/zedis/commit/9a9944427a3cf79340bddb83201172fd4858b045))
- *(keys)* Export selections as readable JSON/CSV alongside the binary dump - ([ff8953c](https://github.com/vicanso/zedis/commit/ff8953c7949a2c3974c3862cb6413d5830dfbbea))
- *(memory)* Analyze local RDB dumps offline in the memory analyzer - ([c522dac](https://github.com/vicanso/zedis/commit/c522dace920803fbb91b3ee727d596ce83135471))
- *(pubsub)* Surface Pub/Sub in the Tools menu and command palette - ([a891a38](https://github.com/vicanso/zedis/commit/a891a3851b5edf02c8f103ba729ffc46f497d5d3))
- *(pubsub)* Support sharded Pub/Sub (SSUBSCRIBE/SPUBLISH, Redis 7+) - ([aeca4d3](https://github.com/vicanso/zedis/commit/aeca4d3fd753f5ded841243c374aadff8beb4881))
- *(release)* Ship deb/rpm packages, finish Flathub prep, automate version bumps - ([d5528d6](https://github.com/vicanso/zedis/commit/d5528d6e0ec4d5a9075f9bc936410461e2e42894))
- *(servers)* Import connections from ARDM and Tiny RDM exports - ([d339750](https://github.com/vicanso/zedis/commit/d33975077cde696f2b0fbe6fc0f9b8f65d37a3e9))
- *(settings)* User-configurable HTTP/SOCKS proxy with encrypted credentials ([#122](https://github.com/vicanso/zedis/issues/122)) - ([2a77da2](https://github.com/vicanso/zedis/commit/2a77da25bf883bdf875ea6185035a48fa9c112a5))
- *(terminal)* Add an AI command assistant behind the "?" prefix - ([9e924ae](https://github.com/vicanso/zedis/commit/9e924ae3d71318587ccd0ce44cef3eac26d9d57a))
- *(ui)* Surface replication state for plain master-replica setups - ([c28e29b](https://github.com/vicanso/zedis/commit/c28e29bc9b2ae8a9146d828047853683dd4f2288))
- *(ui)* Monitor rate guard, slowlog Top Commands, INFO snapshot diff, live progress - ([53c18ab](https://github.com/vicanso/zedis/commit/53c18ab3c763ff22e2f4a290c9205749f3d3cf22))
- *(ui)* Multi-search export/copy, scroll-to-key on jump, subset export note - ([b3c1282](https://github.com/vicanso/zedis/commit/b3c1282a88c48af2313e32b69405402fc12c6a9f))
- *(ui)* Show per-db key counts in the DB dropdown ([#116](https://github.com/vicanso/zedis/issues/116)) - ([4667c27](https://github.com/vicanso/zedis/commit/4667c2785b962bdc8bbd5fa53c66fc263d8eadb2))

### 🐛 Bug Fixes

- *(ci)* Build cargo-deb/cargo-generate-rpm from source on the 22.04 runner - ([48e2826](https://github.com/vicanso/zedis/commit/48e28261a5ceb43ec0783e548922a11022079099))
- *(info)* Refresh the INFO panel once the restored connection is announced - ([6fc6ea1](https://github.com/vicanso/zedis/commit/6fc6ea1dcd8b97ac6a8f1e3b557c62074c6aa6ce))
- *(ui)* Drop duplicate Linux window controls, correct VibrantLight mapping - ([e7e43cd](https://github.com/vicanso/zedis/commit/e7e43cd2acc2413c47d65017d3e36f668270e206))
- *(ui)* Complete ⌘K tool coverage, dialog scrollbars, cluster multi-db support - ([7f578de](https://github.com/vicanso/zedis/commit/7f578dea461fe6b14e282df4cf30bebe9e7ba196))
- *(ui)* Repair key-tree separator handling, ⌘F routing, and loading spinners - ([b048a52](https://github.com/vicanso/zedis/commit/b048a52140f453fd72908bc64b2a520a8e2b1dba))

### 🚜 Refactor

- *(keys)* Stop splitting the key tree inside hash tags and quoted blobs ([#119](https://github.com/vicanso/zedis/issues/119)) - ([7e89c5a](https://github.com/vicanso/zedis/commit/7e89c5a93eb5544e287303a9400bcbd3daeacc85))

### 📚 Documentation

- Sync FEATURES and landing pages with recent product surface - ([de9caac](https://github.com/vicanso/zedis/commit/de9caac3ab01f92c31aaba226b7e138aa08ca492))

## [0.6.6](https://github.com/vicanso/zedis/compare/v0.6.5..v0.6.6) - 2026-08-01

### ⛰️  Features

- *(net)* Route update checks and AI requests through the system proxy ([#122](https://github.com/vicanso/zedis/issues/122)) - ([11ed780](https://github.com/vicanso/zedis/commit/11ed78096225f4dafbf8b77fef38df2bf93b1466))
- *(ssh)* Support passphrase-protected SSH keys for tunnels ([#121](https://github.com/vicanso/zedis/issues/121)) - ([bad574a](https://github.com/vicanso/zedis/commit/bad574a47bfcc9f2a513632126562ec96da19b9b))

### 🐛 Bug Fixes

- *(keys)* Let the code editor's ⌘F search win over the global filter hotkey - ([058c169](https://github.com/vicanso/zedis/commit/058c1698d1ee9ce313c41ee91f86fad79e0a6e24))
- *(ui)* Repair form dialog scrollbar and pin action footer ([#123](https://github.com/vicanso/zedis/issues/123)) - ([ce70e61](https://github.com/vicanso/zedis/commit/ce70e61a8fda69f3890d8c0644b3045b164b7459))

## [0.6.5](https://github.com/vicanso/zedis/compare/v0.6.4..v0.6.5) - 2026-07-29

### ⛰️  Features

- *(servers)* Accept multi-host redis URIs on import, auto-focus paste box - ([aa58461](https://github.com/vicanso/zedis/commit/aa5846182276f51f461dc7a249f1341523565f63))
- *(terminal)* Strip a leading `redis-cli` from pasted commands - ([9ed249a](https://github.com/vicanso/zedis/commit/9ed249a53790dd1a5f388ed06023473f685026a6))

### 🐛 Bug Fixes

- *(palette)* Restore prior focus on dismiss instead of bare blur - ([84d158b](https://github.com/vicanso/zedis/commit/84d158b14f8843998d10fd65177da11d3c61de45))
- *(settings)* Stop a long description from squeezing out the row's control - ([b51ee65](https://github.com/vicanso/zedis/commit/b51ee65040da1ff5d1c385222a63ef60255e75fc))
- *(value-search)* Give the virtualized results list a definite height - ([fc5a9f6](https://github.com/vicanso/zedis/commit/fc5a9f69fb1e18a9849c6c0b5368d10f1ae2c541))

### 📚 Documentation

- Update docs - ([ac8e2ad](https://github.com/vicanso/zedis/commit/ac8e2ad30c9d2aac19271536c56870e645842bb5))

## [0.6.4](https://github.com/vicanso/zedis/compare/v0.6.3..v0.6.4) - 2026-07-24

### ⛰️  Features

- *(editor)* Enrich the no-key empty state with actions and tips - ([3330bcb](https://github.com/vicanso/zedis/commit/3330bcbadace3b09e80369ec3d1127eb4bb348be))
- *(security)* Encrypt config secrets with a per-machine key ([#117](https://github.com/vicanso/zedis/issues/117)) - ([012fe59](https://github.com/vicanso/zedis/commit/012fe596249d208efbfa5b4543ab8b56a5b4939e))

### 🐛 Bug Fixes

- *(dialog)* Dismiss open dialog on Esc instead of swallowing it - ([bd0c683](https://github.com/vicanso/zedis/commit/bd0c683aae95c8ec03a25e98aa19672257ca9433))
- *(i18n)* Repair mojibake in translations and guard against it in build.rs ([#118](https://github.com/vicanso/zedis/issues/118)) - ([1edc42f](https://github.com/vicanso/zedis/commit/1edc42f06519874a4fe42433a7e5c5fb56935bda))
- *(kv-table)* Account for the workspace tab strip in edit-form height - ([9739ff1](https://github.com/vicanso/zedis/commit/9739ff1c334855c55f75d4ab15f425bd0aef2f3d))
- *(tabs)* Persist Home tabs so they survive a restart - ([db7eee2](https://github.com/vicanso/zedis/commit/db7eee235d6ab083d902e4cd8802041f8089a682))

### ⚙️ Miscellaneous Tasks

- *(master-key)* Skip the OS keychain for RUST_ENV=dev runs - ([309939d](https://github.com/vicanso/zedis/commit/309939d2af3137df26531ac7a839a6dd47594ccf))

## [0.6.3](https://github.com/vicanso/zedis/compare/v0.6.2..v0.6.3) - 2026-07-21

### ⛰️  Features

- *(multi-search)* Add title-bar menu entry to open it - ([bfebd7c](https://github.com/vicanso/zedis/commit/bfebd7c3291b37abcf8ae3742644280b30d0b5a0))
- *(tabs)* Add "open servers in a new tab" preference - ([2891824](https://github.com/vicanso/zedis/commit/28918248c8186abeb54448c506cfbfc6d3803abe))
- *(tabs)* Duplicate-tab gesture (⌘⇧-click) and ⌘W to close a tab - ([a737d09](https://github.com/vicanso/zedis/commit/a737d0939c95d1723e91853fc03bff2d7f5d07ec))
- *(title-bar)* Inline × on the update chip to dismiss it for the session - ([1a5ad02](https://github.com/vicanso/zedis/commit/1a5ad02fc4318f30a70f1d2abddce27b269537d8))
- *(ui)* Surface keyboard shortcuts on the controls they belong to - ([0068bff](https://github.com/vicanso/zedis/commit/0068bff0151221b3ee07df5a14e81cd04cd6848b))
- Multi-database key search palette (⌘⇧F) - ([ec2d7c3](https://github.com/vicanso/zedis/commit/ec2d7c398129f15c209e2344ac242e0e32a230ca))

### 🐛 Bug Fixes

- *(key-tree)* Keep re-search clean while a prefix "Load more" is in flight - ([9f92019](https://github.com/vicanso/zedis/commit/9f92019e228763fda02573b373eaacd986fa5900))

### 🚜 Refactor

- *(settings)* Pin 14px default UI font size + compact status-bar chips - ([985822d](https://github.com/vicanso/zedis/commit/985822d4d3d4b74286ca1a5d7e2de3b26a91de5d))
- *(status-bar)* Native ghost buttons for right-side chips - ([f439ab4](https://github.com/vicanso/zedis/commit/f439ab458453e2633dfc0fa65a8d646ee9b71058))
- *(ui)* Polish multi-database search palette layout - ([1f4908b](https://github.com/vicanso/zedis/commit/1f4908bdab5ea0558d4f0600d12feac719f4edbe))
- Change key tree min width - ([3f30f80](https://github.com/vicanso/zedis/commit/3f30f804807f6ea530861ab358de5f90d873a33c))

### 📚 Documentation

- Update readme - ([61fcecc](https://github.com/vicanso/zedis/commit/61fceccf32a66af4c7d0524283a30a04d09177f5))

### ⚡ Performance

- *(multi-search)* Use a fixed SCAN COUNT of 1000, not the result cap - ([ff79217](https://github.com/vicanso/zedis/commit/ff79217c71da48b519ff6e30b4ef072d7b8398aa))

### 🎨 Styling

- *(tables)* Mute column-header text (drop primary accent) - ([f164707](https://github.com/vicanso/zedis/commit/f164707d2fb6984342cf3c1e5573507f85ceacaa))

### ⚙️ Miscellaneous Tasks

- *(smoke)* Add a hard macOS first-frame gate; linux stays a build gate - ([4643b41](https://github.com/vicanso/zedis/commit/4643b4115295bc3f7f9b842f17f4f5f745d972d4))
- Pin all workflows to Rust 1.97.1 - ([9e5eb41](https://github.com/vicanso/zedis/commit/9e5eb41e30c7900b243aed63b5a21bc065132918))

### I18n

- *(kv-table)* Localize Field/Value/Score/Entry Id/TTL headers - ([0f1d066](https://github.com/vicanso/zedis/commit/0f1d066b4303e37925a9cd6a288bad8dcfb2d885))

## [0.6.2](https://github.com/vicanso/zedis/compare/v0.5.4..v0.6.2) - 2026-07-18

### ⛰️  Features

- *(capability)* Wire read-class capabilities; harden CI publish flow - ([b118996](https://github.com/vicanso/zedis/commit/b118996516a41dda40c80feae4903c27966e4636))
- *(command-stats)* Filter idle/self noise, summary, export, fix first-sample flash - ([856b803](https://github.com/vicanso/zedis/commit/856b8039e8e18c3727e40b8fb5c28820c8ad49ad))
- *(config)* Add help text for 39 more Redis config params - ([7c2635d](https://github.com/vicanso/zedis/commit/7c2635de903903e7220e3561817ccb0134687d72))
- *(functions)* Sticky form + templates, FCALL, filter, DUMP/RESTORE/FLUSH/STATS - ([fcbb7a2](https://github.com/vicanso/zedis/commit/fcbb7a21469b0217b747d5606db28cedf38ac04d))
- *(keyspace)* Empty states, filters, pause/export, enable presets - ([4e4aa9a](https://github.com/vicanso/zedis/commit/4e4aa9a42ba683121fc32fdc7773ccf68642efd4))
- *(kv-table)* Resizable entry panel width, persisted globally - ([ce39eb1](https://github.com/vicanso/zedis/commit/ce39eb18da496769923d4409fc470e3d13e62b28))
- *(lua-scripts)* Sticky form, templates, cache warm/flush, filter, import/export - ([b122e8b](https://github.com/vicanso/zedis/commit/b122e8b15b1d45c13566b88ce3c51269e73d154c))
- *(persistence)* Richer status cards, CONFIG policy, cluster rows, completion toasts - ([c51f715](https://github.com/vicanso/zedis/commit/c51f7159cf1c50694f16b207e97e39526a33c3d4))
- *(tabs)* Per-tab ⌘1–8 shortcut hints; fix inactive title color - ([81aec22](https://github.com/vicanso/zedis/commit/81aec22ca55d6846e50ae78d4c755dce3f4b118c))
- *(tabs)* Middle-click close, context menu, drag reorder - ([5ad3f10](https://github.com/vicanso/zedis/commit/5ad3f107a27813cfdb05f671c7f1c76266b866f9))
- *(topology)* Nodes UX, ClusterWrite gate, reshard pickers, slot/load links - ([aac057f](https://github.com/vicanso/zedis/commit/aac057f104bf11512c487a4e349bdc28cc509431))
- *(update)* Live download progress, then quit to install - ([c06bd69](https://github.com/vicanso/zedis/commit/c06bd697e454316004f1dbc486d8b13ce55c132a))
- *(value)* Size-gate oversized String/JSON loads; enforce read-only in bytes editor - ([cee17ab](https://github.com/vicanso/zedis/commit/cee17abd5e30d71774357086b631289d30338645))
- Polish status/title bar and topology lag; drop clippy allows - ([01807ef](https://github.com/vicanso/zedis/commit/01807efb7b0fd795ad784cf05c6d22b46bf22985))
- Value-search UX polish and ⌘1–8 workspace tab switching - ([c4a0e86](https://github.com/vicanso/zedis/commit/c4a0e861facaaad6f338ca389fbe27689768196d))

### 🐛 Bug Fixes

- *(acl)* Restore the user editor — missing footer, inputs losing state - ([b0a594e](https://github.com/vicanso/zedis/commit/b0a594e20f0771d637c76e6739b8f10a5a3aaa14))
- *(config)* Stop edit cards ballooning in the parameter grid - ([338f8e8](https://github.com/vicanso/zedis/commit/338f8e88ba6a9fc454964b8ed8f58b9e99769d2b))
- *(editor)* Stop the key name collapsing to an ellipsis - ([addc659](https://github.com/vicanso/zedis/commit/addc659bec2f42cdb146fa6e3500ddd155e4d2b3))
- *(focus)* Keep ⌘F working after workspace tab switches - ([7447d97](https://github.com/vicanso/zedis/commit/7447d97244350dfab21f3ff7803498a322a1340f))
- *(tables)* Vertically center header text in all custom render_th - ([3071f26](https://github.com/vicanso/zedis/commit/3071f26fcfe39d38dba38640e4c03bd73707a3a9))
- *(ui)* Scrollbars clipped by max_h in trash dialog and import preview - ([409a495](https://github.com/vicanso/zedis/commit/409a495ca094a265f7199b16aadbe320afe07bf2))
- *(value)* Keep NUL-bearing bytes as Bytes so bitmaps are detected - ([5e2a54a](https://github.com/vicanso/zedis/commit/5e2a54aaaa93d149b85e30280a3d3e49da401634))

### 🚜 Refactor

- *(clients)* Filter by client type; fix truncated cells - ([93941ba](https://github.com/vicanso/zedis/commit/93941ba023a343ee0ea36f79823100fce2502ff4))
- *(config)* Move help docs to embedded per-locale JSON - ([76d194d](https://github.com/vicanso/zedis/commit/76d194d8670aed25e22b74474bc0cbab69293cb5))
- *(connection)* Extract the connection layer into zedis-connection - ([8d31935](https://github.com/vicanso/zedis/commit/8d319356ecf28d082d11eee87471364e9ff85b9f))
- *(connection)* Drop the gpui dependency from the connection layer - ([ced69a7](https://github.com/vicanso/zedis/commit/ced69a7ce3657c66f80afa17acd9c919decee19f))
- *(db)* Extract zedis-db and split the error type by domain - ([e2b131b](https://github.com/vicanso/zedis/commit/e2b131bcbb260c39b628c61bfbed8d2d69ee10c5))
- *(search)* Smarter query chips, examples, pagination, SORTBY/DIALECT - ([b46de6e](https://github.com/vicanso/zedis/commit/b46de6e12f54b4b369f5c126bb58f65fd62c7512))
- *(sidebar)* Label on the collapse toggle when expanded - ([33e623d](https://github.com/vicanso/zedis/commit/33e623dc4922c3660d3c025bfbf522025ca91db1))
- *(slowlog)* Keyword filter; commands as a checkable dropdown - ([a922ce1](https://github.com/vicanso/zedis/commit/a922ce14af217488981ec08a90979bf8170b7d99))
- *(status-bar)* Show connection health as a link/unlink icon ([#111](https://github.com/vicanso/zedis/issues/111)) - ([23e0e73](https://github.com/vicanso/zedis/commit/23e0e735168c495844c51721d6e4a2fa96c9cbd3))
- *(ui)* Primary blue, full-height sidebar, filter shortcuts - ([5d47713](https://github.com/vicanso/zedis/commit/5d477135ffc20ab03f4e1d5d89cdf2e579999b85))
- *(views)* Memory-analysis dropdown + Analyze fix; MONITOR production warning - ([baef9a0](https://github.com/vicanso/zedis/commit/baef9a054f8454aa75637f7d003c9f3ce6e39976))
- *(views)* Split the four largest view files into submodules - ([656eccf](https://github.com/vicanso/zedis/commit/656eccf8b51c27f987ab715ba412c5b7053ec038))

### 📚 Documentation

- Crate READMEs and workspace-tab interactions in FEATURES - ([c3ce9ab](https://github.com/vicanso/zedis/commit/c3ce9ab297bbdf4ff3a1c2758a941830535f0444))

### ⚡ Performance

- *(i18n)* Parse embedded locales lazily, one per first lookup - ([7f314af](https://github.com/vicanso/zedis/commit/7f314af580e9d421228b88200c97f35a7e571b51))
- *(key-tree)* Arc-share key TTLs and cut build-time string churn - ([e85e0c1](https://github.com/vicanso/zedis/commit/e85e0c1160b2e3054c6a0ebf830a942dd91535ba))
- Cut idle cluster/UI churn and speed value-search / palette paths - ([2232cc8](https://github.com/vicanso/zedis/commit/2232cc804dacae2855883db0996780a5d60d2458))
- Cut redundant I/O and per-frame work across hot paths - ([28ade35](https://github.com/vicanso/zedis/commit/28ade3517ab475fd396e22650d8f4d8379439004))

### ⚙️ Miscellaneous Tasks

- *(i18n)* Drop 46 unused locale keys across all languages - ([5c8ea3c](https://github.com/vicanso/zedis/commit/5c8ea3c2676b775cc535068be8a9a6989192280d))
- *(publish)* Rewrite upload_asset.sh with the gh CLI - ([ff945bd](https://github.com/vicanso/zedis/commit/ff945bd4b43a5ce1f9645252def830d85b5682bb))
- *(publish)* Don't create a draft when the tag already has a release - ([b2e463c](https://github.com/vicanso/zedis/commit/b2e463c0d06cd6531592ea122f358f302f756b95))
- *(smoke)* Linux smoke was never green — drop the self-drive, go best-effort - ([ecf226f](https://github.com/vicanso/zedis/commit/ecf226f7f7891339ff2149890f0bf68811fa02e6))
- *(smoke)* Self-drive frames in smoke mode; add per-push Linux gate - ([00010db](https://github.com/vicanso/zedis/commit/00010db703dcc0d5cb5272c18d45e4fa7afbd432))
- *(test)* Run the workspace test suite in CI; lock tab-move arithmetic - ([6e6a909](https://github.com/vicanso/zedis/commit/6e6a90908b0add3863e0adf13b4d5f17f84e9362))
- Version 0.6.1 - ([c32b053](https://github.com/vicanso/zedis/commit/c32b05333a13f18bddf66341b253490ebc13b29a))
- Version 0.6.0 - ([a617f85](https://github.com/vicanso/zedis/commit/a617f85d4bb43349417956817e42d839e9067980))

### I18n

- Fill in the English fallbacks across all 7 non-en locales - ([105dccc](https://github.com/vicanso/zedis/commit/105dccc6b8da39cd4aaa54fa3550c5daa96e55fa))

## [0.5.4](https://github.com/vicanso/zedis/compare/v0.5.2..v0.5.4) - 2026-07-11

### ⛰️  Features

- *(capability)* Wire PublishMessage / FunctionWrite / EvalScript gates - ([9a5cbdc](https://github.com/vicanso/zedis/commit/9a5cbdcb7bc8eea111982a1381c190e04d5ddd3e))
- *(clients)* Batch kill filtered client connections - ([57873c5](https://github.com/vicanso/zedis/commit/57873c56604edb07660f1eae2eaa8230452aeda9))
- *(config)* Bilingual (en/zh) full help text in the config popover - ([e6537be](https://github.com/vicanso/zedis/commit/e6537be8d9bf3cf88d3edda92bfb17889a61a434))
- *(connection)* Add read-only capability matrix with table-driven tests - ([3658a2a](https://github.com/vicanso/zedis/commit/3658a2adf52060181de010f0f43bc3c0a3f9ef55))
- *(docs)* Add GitHub Pages landing site for zedis.net - ([ef7bc72](https://github.com/vicanso/zedis/commit/ef7bc720488614cfdeb188d6c8ff58aeb28f9090))
- *(help)* In-panel help popovers for specialized panels - ([1957b25](https://github.com/vicanso/zedis/commit/1957b254119c0845b8579e0d5602a17c1c5e3267))
- *(key-tree)* Copy / rename / favorite in the context menu - ([2deda1d](https://github.com/vicanso/zedis/commit/2deda1db4929e4ad3f4ddc36bb27ab3e23a031b7))
- *(key-tree)* Batch tag selection, folder tag aggregates, surface Tag filter - ([46c9369](https://github.com/vicanso/zedis/commit/46c936909ebae021c1c2d30072fef97de416738b))
- *(key-tree)* Combine type, tag, and TTL filters with local AND - ([db3e3cd](https://github.com/vicanso/zedis/commit/db3e3cd873221974ac6b160131409ef7dcc2eca2))
- *(keys)* Recently opened keys — key-tree menu and ⌘P Quick Open - ([73978ce](https://github.com/vicanso/zedis/commit/73978ce41e5869fb55a00d48ef86cd10f5a9f0b1))
- *(migration)* Conflict strategy preview and move Import Keys to Tools - ([93e7df6](https://github.com/vicanso/zedis/commit/93e7df691680950f8dc040c499f9ac914612bc2c))
- *(servers)* Per-server key-tree prefs and Keys form tab - ([d249ddb](https://github.com/vicanso/zedis/commit/d249ddbaa4f67877415851e01471ad4c91ba5a32))
- *(settings)* Configurable UI and monospace fonts - ([5194ee5](https://github.com/vicanso/zedis/commit/5194ee51267059407a314e15459ed2e09977412e))
- *(sidebar)* Theme-aware logo (light variant on dark themes) - ([e3b5fbe](https://github.com/vicanso/zedis/commit/e3b5fbe394ccb92bf6ed94d9785d801c81b6c3d1))
- *(sidebar)* Rework home row and collapse toggle - ([d803c95](https://github.com/vicanso/zedis/commit/d803c95a6ea8c88f09925a669a50f5779fb299f3))
- *(status-bar)* Connect/disconnect toggle on the health dot ([#111](https://github.com/vicanso/zedis/issues/111)) - ([1e9a13c](https://github.com/vicanso/zedis/commit/1e9a13c547662231121706eeb84535d4c3fe1aa7))
- *(tabs)* Multi-connection workspace tabs - ([07cfab9](https://github.com/vicanso/zedis/commit/07cfab9ba08aeaa4cc9f1c60de2e8ad3ae137de8))
- *(theme)* Brand-blue primary for default light/dark themes - ([00f371f](https://github.com/vicanso/zedis/commit/00f371fa2f13375c11f5bae4a1fadcd77d2b2509))
- *(topology)* Slot map, node load heatmap, and reshard wizard - ([c5fa55f](https://github.com/vicanso/zedis/commit/c5fa55fa9802178e438298b48aaa70377d3aea32))
- *(views)* Jump to key from Monitor / Keyspace / Memory Analyzer - ([4f06d06](https://github.com/vicanso/zedis/commit/4f06d06d07e346329e5c9c2ccdd6e3b5a5313455))

### 🐛 Bug Fixes

- *(about)* Make the About window movable - ([d8bc7a3](https://github.com/vicanso/zedis/commit/d8bc7a336a6258dbf037a6051c04f47f425dbf12))
- *(content)* Clear startup loading skeleton when server load finishes - ([b40a999](https://github.com/vicanso/zedis/commit/b40a999c17f599e8aa36e3640e2b429008c4d58e))
- *(docs)* Make Download button label high-contrast on dark landing page - ([72ef324](https://github.com/vicanso/zedis/commit/72ef324109a17785026ee6bbcfb92da5b14ff16d))
- *(docs)* Host screenshots in docs/images and brand ZEDIS - ([5f75918](https://github.com/vicanso/zedis/commit/5f7591828bae27a7ae6ab7bb46d8ad8895d20f19))
- *(key-tree)* Keep folder refresh in read-only context menu ([#114](https://github.com/vicanso/zedis/issues/114)) - ([76916cb](https://github.com/vicanso/zedis/commit/76916cb0bed0834b60f4c80b00ead8f42cfcf6ce))
- *(linux)* Set window title and app_id so Wayland shows name and icon ([#106](https://github.com/vicanso/zedis/issues/106)) - ([8edb191](https://github.com/vicanso/zedis/commit/8edb191a7365ce2a2db34c117867b0967689ffab))
- *(startup)* Load proto/script/lua caches before the window opens ([#105](https://github.com/vicanso/zedis/issues/105)) - ([011c0dd](https://github.com/vicanso/zedis/commit/011c0dd4a1726975d56ec068a424a7d702c23901))
- *(titlebar)* Baseline-align server name and host - ([8d5904c](https://github.com/vicanso/zedis/commit/8d5904c3984d36f9802b8f6802d2c22278860996))
- *(tray)* Sync quick-connect with main window via GlobalEvent - ([5a3f498](https://github.com/vicanso/zedis/commit/5a3f498775062009b7c13b21de2eaf8872662c23))
- *(update)* Show scrollbar for long release notes in the update dialog - ([15abde2](https://github.com/vicanso/zedis/commit/15abde2540a4e92c22c12c1a7a4f25f900ec74c3))
- *(updater)* Restore markdown release notes in the update prompt - ([e71fc67](https://github.com/vicanso/zedis/commit/e71fc672fee0faa927afe4297502296eddc00495))

### 🚜 Refactor

- *(content)* Keep key-tree across server tool routes - ([aa7aa55](https://github.com/vicanso/zedis/commit/aa7aa557e77c9a3ead682cb9f2c2825f6274e377))
- *(kv-table)* Gate modes through the capability matrix - ([5fbecbb](https://github.com/vicanso/zedis/commit/5fbecbbb07ead909f7b461190e667984735b5a85))
- *(kv-table)* Scale edit-form field heights with the font size ([#108](https://github.com/vicanso/zedis/issues/108)) - ([f9c5e92](https://github.com/vicanso/zedis/commit/f9c5e92665bfa77fb109ff3e56972e58bc96e749))
- *(kv-table)* Allow entry preview on read-only connections ([#109](https://github.com/vicanso/zedis/issues/109)) - ([3acd890](https://github.com/vicanso/zedis/commit/3acd8903ba04c3e03273e5e7ad1f4f8a897926e2))
- *(views)* Split oversized view files into submodules - ([390695d](https://github.com/vicanso/zedis/commit/390695d37c34e4ec0e97e91dcd39e06af04478df))

### ⚙️ Miscellaneous Tasks

- Update dependencies - ([d90a802](https://github.com/vicanso/zedis/commit/d90a8025451f314246d144c8542cb12c87e9a23d))

## [0.5.2](https://github.com/vicanso/zedis/compare/v0.5.1..v0.5.2) - 2026-07-05

### ⛰️  Features

- *(keys)* Local recycle bin for deleted keys - ([11b0a84](https://github.com/vicanso/zedis/commit/11b0a844e5c7148647e4490f6de1959fc91d8a1b))
- *(metrics)* Persist metrics history with 1h/24h/7d chart ranges - ([37b83f5](https://github.com/vicanso/zedis/commit/37b83f5ed9aace10ade3d42d565e7cd945ee82f7))
- *(servers)* Staged connection diagnostics - ([f4a278c](https://github.com/vicanso/zedis/commit/f4a278c86b8efa522f9db698b4e9ca8427c5beff))

### 🐛 Bug Fixes

- *(tray)* Quick-connect and new-connection broken by route refactor - ([ca9323d](https://github.com/vicanso/zedis/commit/ca9323d81a9c54dae94ee3b4af3b5573016cfc52))

### 🚜 Refactor

- *(icon)* Update zedis icons - ([28c5cee](https://github.com/vicanso/zedis/commit/28c5cee81c48f5516bdea51978586f23fe72cfb2))

### 🧪 Testing

- Add route-logic tests and cross-platform smoke gate - ([d10113b](https://github.com/vicanso/zedis/commit/d10113bd008fe6a238ab3cedbaba735612ed6dff))

## [0.5.1](https://github.com/vicanso/zedis/compare/v0.4.6..v0.5.1) - 2026-07-04

### ⛰️  Features

- *(key-tree)* Sticky ancestor breadcrumb and large-tree polish - ([ea27724](https://github.com/vicanso/zedis/commit/ea277240a0cf6d4856524c8abf5c45d6c10f2a4d))
- *(servers)* Passphrase-encrypted share tokens for config export/import - ([4d849aa](https://github.com/vicanso/zedis/commit/4d849aa6995f561ee3fb3ad76acfb6d8b26b17dd))
- *(ssh)* Smarter agent auth — pinned .pub key, success memory, fail fast on disconnect ([#107](https://github.com/vicanso/zedis/issues/107)) - ([2597385](https://github.com/vicanso/zedis/commit/2597385e250d05f4852714a6b78235dcd3ce02a6))
- *(status-bar)* Full-width bottom bar with design-aligned styling - ([7dad4ac](https://github.com/vicanso/zedis/commit/7dad4acadbf46d86a74bb021a9713f674256b745))
- Bundle a monospace font across data views and restructure + persist routing - ([c57ca19](https://github.com/vicanso/zedis/commit/c57ca191fda4e034764ff45fc631a85b28c189b7))

### 🐛 Bug Fixes

- *(editor)* Honor the read-only toggle on already-open value editors - ([cbcd50d](https://github.com/vicanso/zedis/commit/cbcd50da83f56e8b51c07273b69257677471eebe))
- *(key-tree)* Attribute and order nested "Load more" rows - ([6467bed](https://github.com/vicanso/zedis/commit/6467bed2b665db146943820b18f3ba185c45db7e))
- *(views)* Guard config load on empty server, brighten RediSearch schema text - ([4965a96](https://github.com/vicanso/zedis/commit/4965a96e11c97babd4d1a89b47a3f887da517b2e))
- Fixed the issue where the main window would not appear after Windows startup. ([#98](https://github.com/vicanso/zedis/issues/98)) - ([30ff3a7](https://github.com/vicanso/zedis/commit/30ff3a75a383b0c33d9e24953e3b97a7665e7380))

### 🚜 Refactor

- *(connection)* Hint at TLS on dropped links + handle servers without ROLE - ([29a619e](https://github.com/vicanso/zedis/commit/29a619e70a4bc234abd83c1d2446dd67172f64b6))
- *(editor)* Redesign value-editor toolbar and add undo/redo - ([940bf7d](https://github.com/vicanso/zedis/commit/940bf7d7196a33808ebc4d3f127b03a8cbe378dd))
- *(key-tree)* Restyle rows to match the design mockup - ([60049c3](https://github.com/vicanso/zedis/commit/60049c3e1d8199c66eb63db69beaadbcb0fb7927))
- *(servers)* Redesign the dashboard — toolbar, search, and footer actions - ([3fb20a7](https://github.com/vicanso/zedis/commit/3fb20a7534d9779559d1976eda58c137ee6bc602))
- *(sidebar)* Redesign server rail with database icons and a collapsible icon-only mode - ([79f5ca5](https://github.com/vicanso/zedis/commit/79f5ca50f9735648729bdafa9203e07c64fe9d4f))
- *(ui)* Apply monospace font to editor, status bar, key-tree, value editors and data panels - ([0fbd699](https://github.com/vicanso/zedis/commit/0fbd699c4c8a05aaa086a257012e72e671b09484))
- *(ui)* Bundle JetBrains Mono and apply it across data views - ([a584a4f](https://github.com/vicanso/zedis/commit/a584a4fcd2448a2ee0522b26965fd94700194362))
- *(updater)* Disable in-app update check for App Store builds - ([45efbaf](https://github.com/vicanso/zedis/commit/45efbaf2623cc65d29199fa93bf34b584b7244a6))
- *(updater)* Move update chip to the title bar with click-to-recheck - ([267aff5](https://github.com/vicanso/zedis/commit/267aff5fe4e8d81e86f358c67445c07f7a3c3294))
- Adjust spinner for views - ([b4ebf24](https://github.com/vicanso/zedis/commit/b4ebf240c4d819e0002f6752bea4439b668ac232))
- Adjust route server schema - ([045d8a1](https://github.com/vicanso/zedis/commit/045d8a1eba299c379fc73599467542a65436aa03))
- Key-tree hover/progress polish, grouped counts - ([d7ff119](https://github.com/vicanso/zedis/commit/d7ff119c6ab9a89488daab0c04fd8cdf4d411481))

### ⚙️ Miscellaneous Tasks

- Adjust schedule build - ([daff635](https://github.com/vicanso/zedis/commit/daff635f4cf5ae8cfa274ac555633a05be719e11))
- Adjust development build - ([e193829](https://github.com/vicanso/zedis/commit/e193829964151ed2ee39aacfc5292c10a8a3776f))
- Version 0.5.0 - ([faffff2](https://github.com/vicanso/zedis/commit/faffff29fdc093b22300b84fa28f1cb8d02a1fcc))
- Add script for flatpak and widget - ([d7b88c3](https://github.com/vicanso/zedis/commit/d7b88c38c361ed655f621b44fb8ee1b45544bb71))

## [0.5.0](https://github.com/vicanso/zedis/compare/v0.4.6..v0.5.0) - 2026-07-03

### ⛰️  Features

- *(key-tree)* Sticky ancestor breadcrumb and large-tree polish - ([ea27724](https://github.com/vicanso/zedis/commit/ea277240a0cf6d4856524c8abf5c45d6c10f2a4d))
- *(servers)* Passphrase-encrypted share tokens for config export/import - ([4d849aa](https://github.com/vicanso/zedis/commit/4d849aa6995f561ee3fb3ad76acfb6d8b26b17dd))
- *(status-bar)* Full-width bottom bar with design-aligned styling - ([7dad4ac](https://github.com/vicanso/zedis/commit/7dad4acadbf46d86a74bb021a9713f674256b745))
- Bundle a monospace font across data views and restructure + persist routing - ([c57ca19](https://github.com/vicanso/zedis/commit/c57ca191fda4e034764ff45fc631a85b28c189b7))

### 🐛 Bug Fixes

- *(editor)* Honor the read-only toggle on already-open value editors - ([cbcd50d](https://github.com/vicanso/zedis/commit/cbcd50da83f56e8b51c07273b69257677471eebe))
- *(key-tree)* Attribute and order nested "Load more" rows - ([6467bed](https://github.com/vicanso/zedis/commit/6467bed2b665db146943820b18f3ba185c45db7e))
- *(views)* Guard config load on empty server, brighten RediSearch schema text - ([4965a96](https://github.com/vicanso/zedis/commit/4965a96e11c97babd4d1a89b47a3f887da517b2e))

### 🚜 Refactor

- *(connection)* Hint at TLS on dropped links + handle servers without ROLE - ([29a619e](https://github.com/vicanso/zedis/commit/29a619e70a4bc234abd83c1d2446dd67172f64b6))
- *(editor)* Redesign value-editor toolbar and add undo/redo - ([940bf7d](https://github.com/vicanso/zedis/commit/940bf7d7196a33808ebc4d3f127b03a8cbe378dd))
- *(key-tree)* Restyle rows to match the design mockup - ([60049c3](https://github.com/vicanso/zedis/commit/60049c3e1d8199c66eb63db69beaadbcb0fb7927))
- *(servers)* Redesign the dashboard — toolbar, search, and footer actions - ([3fb20a7](https://github.com/vicanso/zedis/commit/3fb20a7534d9779559d1976eda58c137ee6bc602))
- *(sidebar)* Redesign server rail with database icons and a collapsible icon-only mode - ([79f5ca5](https://github.com/vicanso/zedis/commit/79f5ca50f9735648729bdafa9203e07c64fe9d4f))
- *(ui)* Apply monospace font to editor, status bar, key-tree, value editors and data panels - ([0fbd699](https://github.com/vicanso/zedis/commit/0fbd699c4c8a05aaa086a257012e72e671b09484))
- *(ui)* Bundle JetBrains Mono and apply it across data views - ([a584a4f](https://github.com/vicanso/zedis/commit/a584a4fcd2448a2ee0522b26965fd94700194362))
- *(updater)* Disable in-app update check for App Store builds - ([45efbaf](https://github.com/vicanso/zedis/commit/45efbaf2623cc65d29199fa93bf34b584b7244a6))
- *(updater)* Move update chip to the title bar with click-to-recheck - ([267aff5](https://github.com/vicanso/zedis/commit/267aff5fe4e8d81e86f358c67445c07f7a3c3294))
- Adjust spinner for views - ([b4ebf24](https://github.com/vicanso/zedis/commit/b4ebf240c4d819e0002f6752bea4439b668ac232))
- Adjust route server schema - ([045d8a1](https://github.com/vicanso/zedis/commit/045d8a1eba299c379fc73599467542a65436aa03))
- Key-tree hover/progress polish, grouped counts - ([d7ff119](https://github.com/vicanso/zedis/commit/d7ff119c6ab9a89488daab0c04fd8cdf4d411481))

### ⚙️ Miscellaneous Tasks

- Add script for flatpak and widget - ([d7b88c3](https://github.com/vicanso/zedis/commit/d7b88c38c361ed655f621b44fb8ee1b45544bb71))

## [0.4.6](https://github.com/vicanso/zedis/compare/v0.4.4..v0.4.6) - 2026-06-27

### ⛰️  Features

- *(config)* Loading indicator + type-aware editing ([#97](https://github.com/vicanso/zedis/issues/97)) - ([f2730e9](https://github.com/vicanso/zedis/commit/f2730e9b35242f5c4bb1bcd7d7cb4d70ce39540e))
- *(startup)* Show a clear error and exit when the database is locked - ([16de150](https://github.com/vicanso/zedis/commit/16de150a2a8267ee6199a744bc60f3752b99017f))
- *(updater)* Add download progress and refine update logic - ([2e58908](https://github.com/vicanso/zedis/commit/2e58908a736663abf39d8a64350196efc59d5dba))
- *(window)* Remember window position per display (uuid-anchored) - ([74272bc](https://github.com/vicanso/zedis/commit/74272bc1aa7bc24324bbab414bd19bcb07712ac9))
- Add tracing appender log - ([27cbb09](https://github.com/vicanso/zedis/commit/27cbb09496d6cc99555d6f5c1db60e3ca390e37f))
- In-app update check with assisted install - ([45b6ec7](https://github.com/vicanso/zedis/commit/45b6ec77f87e36c3d8533a89a7046c0df8d152db))
- One-click reconnect + ⌘E rename-key shortcut - ([d8c1831](https://github.com/vicanso/zedis/commit/d8c1831842623f9ba71a2c265e929cadf4c01ea8))

### 🐛 Bug Fixes

- *(hash)* Allow adding a field without a TTL (and actually save it) - ([d8af45c](https://github.com/vicanso/zedis/commit/d8af45ccaf135b7f78a22e9ffc85dd585017ae77))

### 🚜 Refactor

- *(settings)* Nest theme & language into submenus - ([19930e6](https://github.com/vicanso/zedis/commit/19930e64aa9189b57cde780e4bb33b0290e10ae4))
- *(ui)* Zed-style settings menu + ⌘W close + startup flash fix - ([fb435d7](https://github.com/vicanso/zedis/commit/fb435d7760ceefdc4ff6f8462583ec23eb7cdd0d))
- *(window)* Cross-platform ⌘W close + extend startup flash fix to Windows - ([8b60b64](https://github.com/vicanso/zedis/commit/8b60b644aca284a14a9992491abd6104ac2cf9e8))
- Adjust file logging, cross-platform shortcuts & config-editor polish - ([f222e05](https://github.com/vicanso/zedis/commit/f222e0557e13b3132b3432daad06a8dc06274f50))
- Surface available updates in the status bar - ([f5c5b7a](https://github.com/vicanso/zedis/commit/f5c5b7a8f1f8cc0666c63356033b3beeec5f5c4b))
- Surface live-tail / MONITOR connection failures - ([9682a37](https://github.com/vicanso/zedis/commit/9682a373ded44b3ce00c703a70f26789875916e0))
- Status-bar reconnect with failure reason + ⌘E rename shortcut - ([7f6eac1](https://github.com/vicanso/zedis/commit/7f6eac11597508ad6f60825dadd1bb7267276058))

### 📚 Documentation

- Update readme - ([8b4ee24](https://github.com/vicanso/zedis/commit/8b4ee24b57672cd4aa9a4563aa262ded4d68ea9a))

### ⚙️ Miscellaneous Tasks

- Update tray lib - ([cc8f238](https://github.com/vicanso/zedis/commit/cc8f2381919761094d6c60b1cd5ee2a09ed60cdf))
- Version 0.4.5 - ([dea9e42](https://github.com/vicanso/zedis/commit/dea9e420f7eff68e7038da110efc4420f57bbae5))

### Build

- *(app-store)* Patch gpui_platform/gpui_macros, not just gpui - ([14eba6d](https://github.com/vicanso/zedis/commit/14eba6d3ec724e3fc006eb8206cc1bf3a3b12183))

## [0.4.5](https://github.com/vicanso/zedis/compare/v0.4.4..v0.4.5) - 2026-06-26

### ⛰️  Features

- *(config)* Loading indicator + type-aware editing ([#97](https://github.com/vicanso/zedis/issues/97)) - ([f2730e9](https://github.com/vicanso/zedis/commit/f2730e9b35242f5c4bb1bcd7d7cb4d70ce39540e))
- *(startup)* Show a clear error and exit when the database is locked - ([16de150](https://github.com/vicanso/zedis/commit/16de150a2a8267ee6199a744bc60f3752b99017f))
- *(updater)* Add download progress and refine update logic - ([2e58908](https://github.com/vicanso/zedis/commit/2e58908a736663abf39d8a64350196efc59d5dba))
- *(window)* Remember window position per display (uuid-anchored) - ([74272bc](https://github.com/vicanso/zedis/commit/74272bc1aa7bc24324bbab414bd19bcb07712ac9))
- Add tracing appender log - ([27cbb09](https://github.com/vicanso/zedis/commit/27cbb09496d6cc99555d6f5c1db60e3ca390e37f))
- In-app update check with assisted install - ([45b6ec7](https://github.com/vicanso/zedis/commit/45b6ec77f87e36c3d8533a89a7046c0df8d152db))
- One-click reconnect + ⌘E rename-key shortcut - ([d8c1831](https://github.com/vicanso/zedis/commit/d8c1831842623f9ba71a2c265e929cadf4c01ea8))

### 🚜 Refactor

- *(settings)* Nest theme & language into submenus - ([19930e6](https://github.com/vicanso/zedis/commit/19930e64aa9189b57cde780e4bb33b0290e10ae4))
- *(ui)* Zed-style settings menu + ⌘W close + startup flash fix - ([fb435d7](https://github.com/vicanso/zedis/commit/fb435d7760ceefdc4ff6f8462583ec23eb7cdd0d))
- *(window)* Cross-platform ⌘W close + extend startup flash fix to Windows - ([8b60b64](https://github.com/vicanso/zedis/commit/8b60b644aca284a14a9992491abd6104ac2cf9e8))
- Adjust file logging, cross-platform shortcuts & config-editor polish - ([f222e05](https://github.com/vicanso/zedis/commit/f222e0557e13b3132b3432daad06a8dc06274f50))
- Surface available updates in the status bar - ([f5c5b7a](https://github.com/vicanso/zedis/commit/f5c5b7a8f1f8cc0666c63356033b3beeec5f5c4b))
- Surface live-tail / MONITOR connection failures - ([9682a37](https://github.com/vicanso/zedis/commit/9682a373ded44b3ce00c703a70f26789875916e0))
- Status-bar reconnect with failure reason + ⌘E rename shortcut - ([7f6eac1](https://github.com/vicanso/zedis/commit/7f6eac11597508ad6f60825dadd1bb7267276058))

## [0.4.4](https://github.com/vicanso/zedis/compare/v0.4.3..v0.4.4) - 2026-06-19

### ⛰️  Features

- Show module/version-gated tools disabled with a why-hint - ([55c9476](https://github.com/vicanso/zedis/commit/55c94767babd3668bb7a5458679cea6b08106661))
- Themes, font slider, per-server DB memory, type filter, palette polish - ([77524ba](https://github.com/vicanso/zedis/commit/77524bab2a2a20a998f2bb42c7e3f9d808e7e3d6))
- VS Code-style scoped command palette (keys, favorites, commands) - ([111f2f2](https://github.com/vicanso/zedis/commit/111f2f2ad2cab2b9500ecd6e8932ff86f0402a64))
- Search loaded keys from the command palette - ([64c36f8](https://github.com/vicanso/zedis/commit/64c36f8e341857c57c9347aadeb8be89bf663496))
- Welcome empty state for the home server list and live connection status dot in the status bar - ([07872cb](https://github.com/vicanso/zedis/commit/07872cb26abb857541968fca422450e73bcc2666))
- Import and export Redis connections - ([6fd5625](https://github.com/vicanso/zedis/commit/6fd5625d86bc64ebdbf453ef94e9e09d5468d529))
- Import Redis Insight connections, with localized import errors - ([ba1ca0f](https://github.com/vicanso/zedis/commit/ba1ca0f5e7c1c0234bbe801d9d9f941863b4bc37))
- Auto-expand single-child folder chains in the key tree - ([d9c2e7d](https://github.com/vicanso/zedis/commit/d9c2e7d2098861c3293d5943343e06bc185d377c))
- Key-tree inline delete + collapsible JSONPath bar - ([3da1f3a](https://github.com/vicanso/zedis/commit/3da1f3a239509714a9749b3c91f072bd18fe53d7))

### 🚜 Refactor

- Empty state for the editor when no key is selected - ([eae6c2f](https://github.com/vicanso/zedis/commit/eae6c2f543d1f01a3754fdd91b11066f29c92c85))

### 📚 Documentation

- Update readme - ([92f2c86](https://github.com/vicanso/zedis/commit/92f2c86b7ea4b75c5dcbcf3cf4d7afb8d95a99d5))

### ⚙️ Miscellaneous Tasks

- Version 0.4.4 - ([21bc3e1](https://github.com/vicanso/zedis/commit/21bc3e18260c1ecbfd81311cc01f398c2c520d00))
- Binary-size + UX tuning and a documentation overhaul - ([80716c8](https://github.com/vicanso/zedis/commit/80716c88a791cff23cf016cac540da0244649c4b))

## [0.4.3](https://github.com/vicanso/zedis/compare/v0.4.2..v0.4.3) - 2026-06-13

### ⛰️  Features

- CSV export for collection editors (Hash/List/Set/Zset/Stream) - ([40e3a29](https://github.com/vicanso/zedis/commit/40e3a29377357c12e8c7eb0a8fbc0bbf0023109f))
- Keyboard shortcut for deleting the selected key - ([99412a2](https://github.com/vicanso/zedis/commit/99412a271b8bf4e3f1121989afd34cf77da2e0de))
- Server env tags as a fixed preset (None/Dev/UAT/Prod) - ([a968b50](https://github.com/vicanso/zedis/commit/a968b5058bf532f76bc32c75c1f5c1a1e9f50cfc))
- Shortcuts overlay, Slow Log export, per-server timeouts; faster conn failure - ([c43a0c9](https://github.com/vicanso/zedis/commit/c43a0c9c0de83ba10bbd519c3abb8762025d4caa))
- Cross-server config diff (CONFIG GET *) - ([311e56c](https://github.com/vicanso/zedis/commit/311e56cd94e4a442c1b3710ece92d58f11833a3d))
- Reuse key_type_badge as component in editor select key titlebar ([#91](https://github.com/vicanso/zedis/issues/91)) - ([280e172](https://github.com/vicanso/zedis/commit/280e172d419a65152de0f303eab506a8053c81ec))
- Value search, command stats, cross-server diff, batch TTL & CSV export - ([0026c5b](https://github.com/vicanso/zedis/commit/0026c5b993388379ea518c37eb0fd561d4c1fda3))
- Command Stats page + Tools menu grouping + persistence card fix - ([fef2517](https://github.com/vicanso/zedis/commit/fef25179807189980f0bc0c33877dcd65a5df2c5))
- HyperLogLog + Bitmap viewers, key rename / cross-server copy - ([891117a](https://github.com/vicanso/zedis/commit/891117ac1d97027fcaa209554f4e83254ad99112))
- GEO map viewer for geospatial sorted sets - ([80d1231](https://github.com/vicanso/zedis/commit/80d123182275c67e69b1aed07351b57719ac653b))
- AI optimization advice for memory analysis - ([242cf1a](https://github.com/vicanso/zedis/commit/242cf1ab2674ff438cb64117b5b7fb016a36e6a2))

### 🐛 Bug Fixes

- Surface swallowed load errors instead of empty panels - ([de659b9](https://github.com/vicanso/zedis/commit/de659b93ac1579649d45d2e6cadeeb2f6756d4c3))
- Memory analysis surfaces scan errors + samples large DBs by default - ([4dff1ad](https://github.com/vicanso/zedis/commit/4dff1ad639db7b1ec3da85a15e77732399285d5b))
- Key type badge sizes to content instead of wrapping - ([f456e28](https://github.com/vicanso/zedis/commit/f456e289acae17a2758466816fc7ccd3c4929539))
- Retry server load after failure when re-selecting from home - ([30476d0](https://github.com/vicanso/zedis/commit/30476d0ed2897d9a021f1b82c84b1de790b39b99))
- Fix lint - ([2db2b23](https://github.com/vicanso/zedis/commit/2db2b234364a5d0df9c810a6d5d8250aeae163e6))
- User-configurable db count + INFO keyspace fallback when CONFIG is blocked ([#88](https://github.com/vicanso/zedis/issues/88)) - ([bafb01f](https://github.com/vicanso/zedis/commit/bafb01f5c7f82eb68bc21c8a16d509b9642516fe))

### 🚜 Refactor

- Move caret to end after selecting a terminal command suggestion ([#90](https://github.com/vicanso/zedis/issues/90)) - ([ed84df6](https://github.com/vicanso/zedis/commit/ed84df6c4b40942a0cf40b38b16c5590e8a0abc8))
- Environment-oriented tag colors - ([e465c96](https://github.com/vicanso/zedis/commit/e465c967e3dfc82dc7927ec8abedd9914bb5957d))

### ⚡ Performance

- Cache metrics chart data at heartbeat instead of per frame - ([6b551b0](https://github.com/vicanso/zedis/commit/6b551b095e011298dbca8161a3ed62eda016c0be))

### ⚙️ Miscellaneous Tasks

- Update dependencies - ([553000c](https://github.com/vicanso/zedis/commit/553000c69ba3a0c49c037c756424fbfa1c148f1e))

### I18n

- Translate status bar tool tooltips (de/es/fr/ja/pt/ru) - ([9b6ed2b](https://github.com/vicanso/zedis/commit/9b6ed2b687045b5812561c26c5e329c2801fdbe8))

## [0.4.2](https://github.com/vicanso/zedis/compare/v0.4.1..v0.4.2) - 2026-06-07

### ⛰️  Features

- Auto-format Unix timestamp string values - ([6671361](https://github.com/vicanso/zedis/commit/667136158b73de803950051ef631aa63dfd95001))
- Multi-line batch mode in the terminal workbench - ([4212667](https://github.com/vicanso/zedis/commit/42126674e2ede0bfbfabb47d2b49fe121bc9fa5a))
- Redis 8 Vector Set viewer with interactive KNN - ([7e59f3a](https://github.com/vicanso/zedis/commit/7e59f3a8e8a8f31dd3fefe495133d7c9506fbd12))
- RedisBloom probabilistic-structure viewer - ([f6dc1ad](https://github.com/vicanso/zedis/commit/f6dc1ad99291a38a60588ce90e21ed6356ba6bbe))
- Esc returns to editor from tool pages - ([26c19e5](https://github.com/vicanso/zedis/commit/26c19e51755898b4740986349aebb20997a11011))
- RedisTimeSeries chart viewer for TSDB-TYPE keys - ([c87f8b9](https://github.com/vicanso/zedis/commit/c87f8b96663f607ff9cc59a7f2f76f787d810796))
- Accept redis:// connection URI in server import - ([86e84e4](https://github.com/vicanso/zedis/commit/86e84e4b151a1616c44b4fbf8b4e6388ae61789c))
- Adaptive key-tree scanning, merged memory analysis, settings reset - ([a53a911](https://github.com/vicanso/zedis/commit/a53a9115d5e869086449242971ae957a20fbf4f5))
- Per-master scan sizing and streaming prefix scan - ([a89cf9d](https://github.com/vicanso/zedis/commit/a89cf9d59e35f403f5f46a51877ed861e93a5bf8))
- SSH tunnel keyboard-interactive auth + TOFU host key verification - ([c40974e](https://github.com/vicanso/zedis/commit/c40974e73129e7635cf197e1bc0f67cb87eb06ed))

### 🐛 Bug Fixes

- Fix cargo fmt - ([f74b937](https://github.com/vicanso/zedis/commit/f74b9373386dd08ae92b91aeb7ac8a1f27cbbb96))
- Show persistent scrollbar in value diff view and bound its height - ([d5068ab](https://github.com/vicanso/zedis/commit/d5068ab928a7d88411415dca122cd665ba047e31))
- Fix typos - ([64800e2](https://github.com/vicanso/zedis/commit/64800e2c826447529a5115f6fbe1aaf9b70bcc22))

### 🚜 Refactor

- Surface server tag in card and sidebar - ([79cdc04](https://github.com/vicanso/zedis/commit/79cdc04c4d5038a08d43875b153f5320a6d73868))

## [0.4.1](https://github.com/vicanso/zedis/compare/v0.4.0..v0.4.1) - 2026-05-31

### ⛰️  Features

- Implement json diff viewer and key space notification support - ([9533aae](https://github.com/vicanso/zedis/commit/9533aae75f394c5a346e0066a8efdb31917fd52e))
- Support keyboard shortcut to refresh key tree - ([ee58f90](https://github.com/vicanso/zedis/commit/ee58f90893088d610132d3969559ad4e70c65a48))
- Support auto-completion for jsonpath input - ([1c4775f](https://github.com/vicanso/zedis/commit/1c4775feaa936747da02146d6611090482a26689))

### 🐛 Bug Fixes

- Resolve focus loss in cmd+k palette after multiple invocations - ([38feaa3](https://github.com/vicanso/zedis/commit/38feaa3000b60329faaa4aadf677b091c90140fd))

### 🚜 Refactor

- Adjust human readable duration - ([3fb8e18](https://github.com/vicanso/zedis/commit/3fb8e184450a5f02907f549caf22670971a5a64d))
- Optimize json data detection in jsonpath evaluation - ([28b1900](https://github.com/vicanso/zedis/commit/28b1900fc87f553275641ed0e1f384ad9a6dd491))
- Optimize the display layout of the command palette - ([d91731b](https://github.com/vicanso/zedis/commit/d91731bc4f2fba25810502ef18a22535078fd8b5))

## [0.4.0](https://github.com/vicanso/zedis/compare/v0.3.4..v0.4.0) - 2026-05-16

### ⛰️  Features

- Support stream consumer group management and live tailing - ([10a9ae1](https://github.com/vicanso/zedis/commit/10a9ae1bb38c45f476322ad4403071afcf605412))
- Implement command palette (cmd+k) with fuzzy search - ([58d3396](https://github.com/vicanso/zedis/commit/58d3396d5a6d39aaab6f872dbae945c881b873b6))
- Support batch insertion via csv/tsv paste for collections - ([7c0c98f](https://github.com/vicanso/zedis/commit/7c0c98feedeab403f0f9ac82e1fe6ad211c62aeb))
- Support grouping and sorting for server configurations - ([637b288](https://github.com/vicanso/zedis/commit/637b288486d3c7dd2e990489b1368b2a50b63923))
- Add lua script editor - ([02ecf0b](https://github.com/vicanso/zedis/commit/02ecf0b68f7fbedc9cf357a33497ba50204389cd))
- Add redis function editor - ([58faeb2](https://github.com/vicanso/zedis/commit/58faeb2742c66a1ff6ece942e849b7ac11a0adf7))
- Add redis search editor and query builder - ([69cd7a0](https://github.com/vicanso/zedis/commit/69cd7a06a8ab99adc3ea29ca8ec0d355c5b43f00))
- Record modification history in memory for data rollback - ([a7de736](https://github.com/vicanso/zedis/commit/a7de73621fa7ace7e27a25aeac0bb74733a2326c))
- Support editing binary data via Hex editor - ([04c5c87](https://github.com/vicanso/zedis/commit/04c5c87c462141198753177eeed1085327fce4c3))
- Add json path filtering support for json data - ([89b6398](https://github.com/vicanso/zedis/commit/89b6398004e755fb51041cbb5a4829bd42817d94))
- Display ttl for keys in the keytree view - ([f5c4c82](https://github.com/vicanso/zedis/commit/f5c4c8234f753fec89f97274252d0926ba66a08f))
- Add key heat score for memory analysis - ([c329457](https://github.com/vicanso/zedis/commit/c329457f25d141b54f416f8a06547150bb87f757))
- Add cluster topology visualization and replication lag monitoring - ([571737b](https://github.com/vicanso/zedis/commit/571737bc316a08aeed565d23624741d17effdeae))
- Add redis 6+ acl management and connection safety features - ([1d17fc4](https://github.com/vicanso/zedis/commit/1d17fc4ac3297ba902bd109e399b3ddf6c32b972))
- Support data import and export functionality - ([d600c37](https://github.com/vicanso/zedis/commit/d600c37c6c9ce6408535c595f8b40c4f5e6ace4f))

### 🐛 Bug Fixes

- Resolve issue where table fails to load more data ([#82](https://github.com/vicanso/zedis/issues/82)) - ([015930b](https://github.com/vicanso/zedis/commit/015930b0c90ccbaa34c805e4e12fee812d55ae15))

### 🚜 Refactor

- Optimize the display of server groups - ([3d588b9](https://github.com/vicanso/zedis/commit/3d588b9cc8c94aea2a6e1caafb9b014d536488d8))

## [0.3.4](https://github.com/vicanso/zedis/compare/v0.3.3..v0.3.4) - 2026-04-26

### ⛰️  Features

- *(keytree)* Add reload support for directory ([#67](https://github.com/vicanso/zedis/issues/67)) - ([3e8a7ba](https://github.com/vicanso/zedis/commit/3e8a7baa27c7c561d3a0e5b6334d7de6978a9bbb))

### 🐛 Bug Fixes

- Fix cargo fmt - ([9967a91](https://github.com/vicanso/zedis/commit/9967a911c8aa5ec21da184cf86937cd0aa0950f0))
- Fix rustls-webpki ([#70](https://github.com/vicanso/zedis/issues/70)) - ([44f533b](https://github.com/vicanso/zedis/commit/44f533bdc9dcca1a73681f746d649c75f1a34eda))

### 🚜 Refactor

- Pipe notifications to application logs - ([626ce37](https://github.com/vicanso/zedis/commit/626ce3724b67e068b1b8da6dafeb56ed0f37ff70))
- Optimize master name retrieval logic for redis sentinel - ([b57fbec](https://github.com/vicanso/zedis/commit/b57fbecca6e4eb2869b6e10967a51a0aa114e0f3))
- Clear list selection when performing a new search - ([e7fd7da](https://github.com/vicanso/zedis/commit/e7fd7da8431e821ea22efca7d6e1b0a3ccd4c487))
- Support config editor - ([06fffb7](https://github.com/vicanso/zedis/commit/06fffb720759f227482298b99ed3ffff38ef0ade))

### ⚙️ Miscellaneous Tasks

- Update github workflow - ([5de6440](https://github.com/vicanso/zedis/commit/5de6440dad0722f719b7e91fb4b03b6f930d96db))

## [0.3.2](https://github.com/vicanso/zedis/compare/v0.3.1..v0.3.2) - 2026-04-12

### ⛰️  Features

- Support custom scripts for data parsing ([#66](https://github.com/vicanso/zedis/issues/66)) - ([c231d7b](https://github.com/vicanso/zedis/commit/c231d7bc9935cf332a52275f2426f0f4a2f26359))
- Support field-level ttl for hash (redis 7.4+) - ([2f93fb4](https://github.com/vicanso/zedis/commit/2f93fb40b983458e5ec3bb8c21bff3038b69d9e9))
- Display loaded redis modules in the status bar - ([a4eb85a](https://github.com/vicanso/zedis/commit/a4eb85a70cbe1658dca5f683ff8904558161f32d))
- Dynamically render database list based on server info ([#66](https://github.com/vicanso/zedis/issues/66)) - ([eeea878](https://github.com/vicanso/zedis/commit/eeea8784e59b3bf5ab571ae3e34a163516e55281))

### 🐛 Bug Fixes

- Limit to a single secondary window per unique page ([#64](https://github.com/vicanso/zedis/issues/64)) - ([3086053](https://github.com/vicanso/zedis/commit/3086053e98f9961bce75b3ced2b693d26c12ed60))

### 🚜 Refactor

- Auto-select exact match key during scan results - ([64afead](https://github.com/vicanso/zedis/commit/64afead9bf112082b29c156885796f3ceef27748))

### 📚 Documentation

- Update readme - ([30398a7](https://github.com/vicanso/zedis/commit/30398a73f2666d21fe4d16730c4433d1c41e22ae))

## [0.3.2](https://github.com/vicanso/zedis/compare/v0.3.0..v0.3.2) - 2026-03-28

### ⛰️  Features

- Add action_button_factory support to kv table for custom actions - ([746f6b8](https://github.com/vicanso/zedis/commit/746f6b802f53807f153c2d5af8ed9d5f1f43c95e))
- Support sorting and status inspection for redis streams ([#61](https://github.com/vicanso/zedis/issues/61)) - ([d487f89](https://github.com/vicanso/zedis/commit/d487f89fae1e4cc41359852912f65871794aa198))
- Add i18n support for more languages - ([ac9c618](https://github.com/vicanso/zedis/commit/ac9c618586516f95396d454d6b5c6afae01e69d9))
- Add support for creating new ReJSON-RL keys ([#59](https://github.com/vicanso/zedis/issues/59)) - ([3fc70c6](https://github.com/vicanso/zedis/commit/3fc70c659c4c94a9be7e826f760816f6395235b8))
- Support partial field updates for redis json using JSON.MERGE - ([eb4ed3d](https://github.com/vicanso/zedis/commit/eb4ed3dd44312717f903cdd52aa4e18cf23a86cf))
- Support overwriting ReJSON-RL data - ([512c69f](https://github.com/vicanso/zedis/commit/512c69f6fb62c0887d063f8784e9665bdce0004b))

### 🐛 Bug Fixes

- Fix loading status of kvtable - ([56bb544](https://github.com/vicanso/zedis/commit/56bb544f79f239bd0437a14461e52eeb1dddff79))
- Fix libcrux-sha3 ([#62](https://github.com/vicanso/zedis/issues/62)) - ([b6b266a](https://github.com/vicanso/zedis/commit/b6b266aebeb8feb3a048c673d6e65170d4a805fa))
- Fix build for macod x86 - ([f3a721c](https://github.com/vicanso/zedis/commit/f3a721c538dc2b835d2cba827abfd106549b2bf6))

### 🚜 Refactor

- *(setting)* Open settings in a separate window - ([d4588c4](https://github.com/vicanso/zedis/commit/d4588c4f432e4ad0b2bd13c59eb63d7ffc2078b9))
- Refine sorting interaction and default order for stream table - ([e8f8b57](https://github.com/vicanso/zedis/commit/e8f8b574bb93484d6fe83e7fd4008e9285b262c4))
- Adjust language and font setting - ([b746c67](https://github.com/vicanso/zedis/commit/b746c67a726aba4bc86527c752ff2fb105897478))
- Enhance stream data visualization in table and form - ([374cb18](https://github.com/vicanso/zedis/commit/374cb18440e6de3151d638d7f39a21b6b9cdcf03))
- Change redis command terminal to read-only editor mode - ([cd588e6](https://github.com/vicanso/zedis/commit/cd588e62fb2842dc5c8ff1ea077a8ff911cf7f09))

### 📚 Documentation

- Adjust PR template to include code merge guidelines - ([dcb23b1](https://github.com/vicanso/zedis/commit/dcb23b10eb5ffb77dcd56be1919c8a03ffafb95d))
- Update demo image - ([aa7c86e](https://github.com/vicanso/zedis/commit/aa7c86edf08fe9035a214a6c9d041619969c1b2a))

### 🎨 Styling

- Optimize Slow Logs toolbar layout and spacing - ([de09f79](https://github.com/vicanso/zedis/commit/de09f79891f1cabb2665a11a6bb2529a5c35a95a))

### ⚙️ Miscellaneous Tasks

- Update rust version - ([1ed238a](https://github.com/vicanso/zedis/commit/1ed238aaee9f053c88552244fedb02150387eb20))
- Update pull request template - ([fbf5968](https://github.com/vicanso/zedis/commit/fbf5968c40618ac0d9110fa4cdb8955876956963))
- Add rustfmt component - ([94395ab](https://github.com/vicanso/zedis/commit/94395abeae836fe9fc07ec509396781cf96e7c78))
- Update dependencies and rust toolchain to latest - ([51642c7](https://github.com/vicanso/zedis/commit/51642c7f309fd346771067390063caafdcc3b2df))


## [0.3.0](https://github.com/vicanso/zedis/compare/v0.2.7..v0.3.0) - 2026-03-19

### ⛰️  Features

- Add read-only support for ReJSON-RL data type ([#59](https://github.com/vicanso/zedis/issues/59)) - ([e38d0c3](https://github.com/vicanso/zedis/commit/e38d0c3debe2d77c1ff17bef7bda1eec9458fb91))
- Implement Live Monitor for real-time command streaming - ([b2bd846](https://github.com/vicanso/zedis/commit/b2bd846a89078ed255701ecb61a1f6f1fc87a1bc))
- Add client management dashboard - ([713ed0d](https://github.com/vicanso/zedis/commit/713ed0d10be1b2c38395644f4d9861d6ee3d547b))
- Add system tray support for quick server status monitoring - ([8bf8d67](https://github.com/vicanso/zedis/commit/8bf8d67edb9bca53afbba3706bbe0b08e3b03247))

### 🐛 Bug Fixes

- Fix clippy error - ([55d7197](https://github.com/vicanso/zedis/commit/55d719708f511f08947871ff958089f674a45d87))
- Resolve single command execution in cli mode - ([f977ff7](https://github.com/vicanso/zedis/commit/f977ff7431ffe67631815baef4739673f7e00b01))
- Resolve incorrect rendering of proto editor - ([02d5f46](https://github.com/vicanso/zedis/commit/02d5f4654dfc3b5745ba3db24c933a4369156a25))
- Fix lz4_flex ([#58](https://github.com/vicanso/zedis/issues/58)) - ([98ab121](https://github.com/vicanso/zedis/commit/98ab1215b64f8198387a98094143b0768a7f38c1))

### 🚜 Refactor

- Unify keytree refresh events and fix sync issue on key deletion - ([ae59e6d](https://github.com/vicanso/zedis/commit/ae59e6dbd567a26524c29367235a18726a422d81))
- Add i18n support for system tray - ([587971d](https://github.com/vicanso/zedis/commit/587971df8f29a4b9e5e6fc0e5a98394135772500))
- Enable system tray for non-Linux platforms only - ([9b71637](https://github.com/vicanso/zedis/commit/9b71637342242e2914750656af9eca017cf7ff4e))
- Only enable system tray for non-Linux platforms only - ([24bddd1](https://github.com/vicanso/zedis/commit/24bddd119ce129cad04a07d5c38be06d26ff3def))
- Optimize error handling and keytree rendering - ([13aa492](https://github.com/vicanso/zedis/commit/13aa492f8cbdf7a123c91d2693a1651e2c928ff4))

### 📚 Documentation

- Change video source to GitHub asset link - ([ad9decc](https://github.com/vicanso/zedis/commit/ad9deccd8dae64b4bee0a33fcb1f1baf72defb4a))
- Update demo video - ([e9e0592](https://github.com/vicanso/zedis/commit/e9e05922376423bafa30dd09acdab771407b181a))

### ⚡ Performance

- Optimize keytree refresh logic during scan operations - ([37eaac4](https://github.com/vicanso/zedis/commit/37eaac4f290025425d9b2c52fc6ab5183cecde68))

### 🎨 Styling

- Optimize status bar layout for better clarity - ([4a01818](https://github.com/vicanso/zedis/commit/4a0181873b92bd0817f38fbd4296028b393bfe32))

### ⚙️ Miscellaneous Tasks

- Update Windows build to generate both MSI and EXE installers ([#49](https://github.com/vicanso/zedis/issues/49)) - ([07da2d4](https://github.com/vicanso/zedis/commit/07da2d4f67e1bea15d6bbbdc7aa579f1c4d288e2))

## [0.2.7](https://github.com/vicanso/zedis/compare/v0.2.6..v0.2.7) - 2026-03-15

### ⛰️  Features

- Add command and execution time filters for slow logs - ([79e43c2](https://github.com/vicanso/zedis/commit/79e43c2b3029b4174e63336650eb8f511c27c016))
- Add connection test feature - ([edb8412](https://github.com/vicanso/zedis/commit/edb8412ef35047e73ecf629d671669b83b4aa252))
- Add memory analysis view for redis keys - ([b55fc2a](https://github.com/vicanso/zedis/commit/b55fc2a0e673feadc72da6cb1cdf0cad4c4e7d72))
- Add slow log table view - ([d8b0b7a](https://github.com/vicanso/zedis/commit/d8b0b7ad9cbc143639bb5c01592dd9ec9578739e))
- Add automatic decoding for message queue data - ([0c585fc](https://github.com/vicanso/zedis/commit/0c585fcfd2ef3d8f6b9ef10fba1d175828b596f5))
- Add table view for pub/sub messages - ([35fec44](https://github.com/vicanso/zedis/commit/35fec4481d061742b9e3fff12d2653f1b501ff78))

### 🐛 Bug Fixes

- *(windows)* Resolve missing icon for application shortcuts - ([9e49211](https://github.com/vicanso/zedis/commit/9e492117adcb8782a3457fbd44f8f6d89fdcd26d))
- Fix git2 ([#32](https://github.com/vicanso/zedis/issues/32)) - ([39d2af0](https://github.com/vicanso/zedis/commit/39d2af0d2c578696e90ad5f975a3b4048fc00c6e))

### 🚜 Refactor

- Prevent empty username and password strings in connection url - ([3e508a0](https://github.com/vicanso/zedis/commit/3e508a059d919ff90bff01d925e6cf92efaff4db))
- Add column sorting to slow logs table - ([1da35a2](https://github.com/vicanso/zedis/commit/1da35a2b3f86d2b845be91108e5c5b69e53723f6))
- Optimize SharedString conversion logic - ([1554519](https://github.com/vicanso/zedis/commit/15545196ae23e84cfb6dec6594260e0b99b53765))
- Adjust pubsub editor - ([c450eee](https://github.com/vicanso/zedis/commit/c450eeec2c6ecdffd36212af7f61ba4fce34f221))
- Optimize redis command documentation generation - ([6737343](https://github.com/vicanso/zedis/commit/6737343d9693e71bfac6e38e1b792840f9708a95))

### 📚 Documentation

- Update documentation - ([be1d5fd](https://github.com/vicanso/zedis/commit/be1d5fda6a292eb7a84daf432fd3144b49d9ac09))

### ⚡ Performance

- Add sleep intervals to profiling to reduce redis server load - ([e1aa72e](https://github.com/vicanso/zedis/commit/e1aa72e8562ef9d0e8d2896f9ae7dbe095e8018e))
- Optimize key scanning and memory sampling logic - ([2bd3c9e](https://github.com/vicanso/zedis/commit/2bd3c9e7bd1e1680e4e112cbe38470208081562f))
- Optimize scan logic for cluster mode - ([6e59a94](https://github.com/vicanso/zedis/commit/6e59a94a841a4d344ab02a31424e8c2c4c2e3eb7))
- Optimize memory analysis using pipelining for better performance - ([643f2d1](https://github.com/vicanso/zedis/commit/643f2d1e82f05d307255164ac4a355c3c68f27ef))

### ⚙️ Miscellaneous Tasks

- Add GitHub issue templates - ([42051da](https://github.com/vicanso/zedis/commit/42051da40cdfa34b2447912410180fffa29e1125))
- Fix cargo wix build for windows - ([be8b8fe](https://github.com/vicanso/zedis/commit/be8b8fe196ecc4c11f2e2796fead715910af548c))
- Fix cargo wix build for windows - ([bf4647a](https://github.com/vicanso/zedis/commit/bf4647a8df95445438ec39c0a143372e32cf7cbd))
- Fix cargo wix build for windows - ([51d3374](https://github.com/vicanso/zedis/commit/51d3374eca5aad09b677a9b20a6ed9346a65eb01))
- Fix cargo wix build for windows - ([30db027](https://github.com/vicanso/zedis/commit/30db0272ae6b046a6bbad8d8a0237b6342a292b4))
- Adjust windows build script - ([7671f08](https://github.com/vicanso/zedis/commit/7671f08ebd8ceb1baaa665cb119a4d72ed483d0e))
- Update wix script - ([a242218](https://github.com/vicanso/zedis/commit/a2422182a20184b7b6f6cb73a8a2b2dfe4f6792e))
- Update wix script - ([f055572](https://github.com/vicanso/zedis/commit/f055572f0548fb450bc60c1051b65749889f1e13))
- Update wix script - ([4ef3e59](https://github.com/vicanso/zedis/commit/4ef3e5939fa85e0c3f2a6f76f8095be5ec11d9a7))
- Update wix script - ([c168de9](https://github.com/vicanso/zedis/commit/c168de9b984851bcd4e2841145a1be945eed25d3))
- Update wix script - ([6c39e08](https://github.com/vicanso/zedis/commit/6c39e08420179f4585bdf5f46c07235bbc7da974))
- Add build script for wix - ([6263856](https://github.com/vicanso/zedis/commit/626385674317c46fb94be3359c74db3eaf12294b))
- Use rustls-pki-types instead of rustls-pemfile ([#4](https://github.com/vicanso/zedis/issues/4)) - ([d31000e](https://github.com/vicanso/zedis/commit/d31000e1a4c4ab7ffcacc7603490fc362c91cf29))

## [0.2.6](https://github.com/vicanso/zedis/compare/v0.2.5..v0.2.6) - 2026-03-08

### ⛰️  Features

- *(ui)* Support adding dynamic fields and editor component in form - ([4420bc9](https://github.com/vicanso/zedis/commit/4420bc9404bd9a4a447dbb531b00ed936fab6a9f))
- *(ui)* Add foot action builder support to zedis form - ([a9a0815](https://github.com/vicanso/zedis/commit/a9a081573fa2e5a9541a15f4735251ecccf632b3))
- Add version detection for valkey - ([fd9f306](https://github.com/vicanso/zedis/commit/fd9f306eee617f57d0ff92ac960f58ed5784736c))
- Add tls support for ssh tunnel connections - ([91becef](https://github.com/vicanso/zedis/commit/91becef5c09c967a6780864beeac7f8fb17ec55b))
- Add support for favoriting keys - ([87560d9](https://github.com/vicanso/zedis/commit/87560d9be575a3dcb9b3db55fe9836ec4509a4ae))
- Add y-axis label support and optimize chart logic - ([b6f7ecd](https://github.com/vicanso/zedis/commit/b6f7ecd1eeda02cd51edc2e9778e409e4062ee00))
- Support pasting values into kv table - ([b493a91](https://github.com/vicanso/zedis/commit/b493a91851ccb640cfbc201d1c65a72105ee8bf3))
- Support copying multiple commands in cli - ([34d6585](https://github.com/vicanso/zedis/commit/34d65855f86b84ac4e8123bddc5c938c78008423))
- Support decimal values for ttl settings - ([adb3d6b](https://github.com/vicanso/zedis/commit/adb3d6b245015b11185c4b9e469d5af9c7d377c0))

### 🐛 Bug Fixes

- Resolve conflict between "test" directory and "test" key - ([0836ed2](https://github.com/vicanso/zedis/commit/0836ed2f074d13322be05704843f2a018227b969))
- Fix get value of form - ([fae10c2](https://github.com/vicanso/zedis/commit/fae10c271f8f96ea24ea2227ec14ca08fdc8f199))
- Keyboard navigation for command history in cli - ([58c5cf9](https://github.com/vicanso/zedis/commit/58c5cf959f0502ea2feb5414ec6fa38b74c6e32c))

### 🚜 Refactor

- *(kv-table)* Optimize edit and add logic - ([a39dc51](https://github.com/vicanso/zedis/commit/a39dc5114f19cb2af28b812a18fd0521e1d38874))
- *(ui)* Migrate form to zedis-ui crate and use custom components - ([85e3983](https://github.com/vicanso/zedis/commit/85e39839d6ddfadb623867370cb63567b6974961))
- Support get connection not from cache pool - ([8e8b56b](https://github.com/vicanso/zedis/commit/8e8b56bfe282ad10bc1313b6c9e9cc55fe3754ea))
- Detect utf8 encoding before decompression to avoid redundant processing - ([8992c54](https://github.com/vicanso/zedis/commit/8992c54c73b97dd4d100bc080c8cd8e050ba5aa4))
- Clarify form field visibility vs submission semantics - ([c5627ac](https://github.com/vicanso/zedis/commit/c5627ac298aa2836a831f2da03648d03187ef5a9))
- Optimize metrics page with i18n label support - ([a28eff4](https://github.com/vicanso/zedis/commit/a28eff41359950b32299d22e8393fe2bf13bf0b6))
- Automatically select and expand directory when adding a new key - ([964bf76](https://github.com/vicanso/zedis/commit/964bf76ffeaa5c9c8312cc7b8396383f51a704fa))
- Skip auto-refresh if data hasn't changed - ([857e10d](https://github.com/vicanso/zedis/commit/857e10da1272e4326ff0161f4480958a68695437))
- Remove appears_transparent from about window - ([301ca09](https://github.com/vicanso/zedis/commit/301ca095ab75610a742091096105a51ce2b7c28c))
- Optimize copy logic and text ellipsis for kv table - ([dac4044](https://github.com/vicanso/zedis/commit/dac4044c698c88a69f09c94f75f416a726d4a929))
- Adjust components - ([eee421b](https://github.com/vicanso/zedis/commit/eee421b568287206ee75f98b2798961ecc9d15c5))
- Optimize element height calculation in KV table - ([548cc70](https://github.com/vicanso/zedis/commit/548cc70d4acfaef36c6f61c908aeeb988cfd0de9))
- Add "About" link to the feature dropdown menu - ([f648e46](https://github.com/vicanso/zedis/commit/f648e46d6e597b10fd7f270c78d1197f805790e7))
- Add system information display to about page - ([067b01d](https://github.com/vicanso/zedis/commit/067b01d17985ff49705ae8bb567c798a3ec815ca))
- Add `FluentBuilder` for dialog and form - ([27fad16](https://github.com/vicanso/zedis/commit/27fad16598f899c9cefdf23a5e295dacd10862b9))
- Adjust dialog component - ([d2f1750](https://github.com/vicanso/zedis/commit/d2f1750a3066902403dbc759b909a5158aa1a3bc))
- Use development versions of gpui and gpui-component - ([6b2a187](https://github.com/vicanso/zedis/commit/6b2a1877ed950ea2d1d5c3a453c1684391412fa1))

### 📚 Documentation

- Update skills - ([89c9090](https://github.com/vicanso/zedis/commit/89c9090a1c6b6244d705c9cff65a0391c079a383))

### ⚙️ Miscellaneous Tasks

- Fix build for linux - ([3c38cad](https://github.com/vicanso/zedis/commit/3c38cad766d9f4e181c1d2cf72bd969e313e7e53))

## [0.2.5](https://github.com/vicanso/zedis/compare/v0.2.4..v0.2.5) - 2026-02-23

### ⛰️  Features

- *(cli)* Support command history navigation ([#37](https://github.com/vicanso/zedis/issues/37)) - ([4d858d6](https://github.com/vicanso/zedis/commit/4d858d6fa647fa398ba40e6842bae0ce90c59d47))
- *(metrics)* Implement server metrics dashboard - ([07657f5](https://github.com/vicanso/zedis/commit/07657f5bc5bb7e33b9b33e344495de3d2a4578bb))
- *(slowlog)* Display slow log count for current period - ([5e99e81](https://github.com/vicanso/zedis/commit/5e99e81013de5ad93369cd9be287ff739b973837))
- Support redis stream data type ([#35](https://github.com/vicanso/zedis/issues/35)) - ([a4c3f61](https://github.com/vicanso/zedis/commit/a4c3f61642bd21c58d44711f52e981088ac47ab0))

### 🐛 Bug Fixes

- Pipeline exception when deleting multiple keys in cluster mode - ([233621a](https://github.com/vicanso/zedis/commit/233621a648be86a566101a4a342c27582022cc35))

### 🚜 Refactor

- *(key)* Trim redis keys before addition - ([6980de3](https://github.com/vicanso/zedis/commit/6980de3beaac45bcbbd5418dc24b925831dae2a3))
- *(kvtable)* Add auto_created field to kv table - ([6d6cb88](https://github.com/vicanso/zedis/commit/6d6cb8847699972e17546e2687043bce26f99c63))
- *(metrics)* Add more metrics - ([8cc684e](https://github.com/vicanso/zedis/commit/8cc684ef932aa9cfe97c8383e370f15b33a9f468))
- *(metrics)* Optimize chart tick display logic - ([031a3e2](https://github.com/vicanso/zedis/commit/031a3e2e9ddc16a94065cfbdd0efc491441324e4))
- *(metrics)* Add more server metric charts - ([ceb18bb](https://github.com/vicanso/zedis/commit/ceb18bbe3169bb2db0706732c4315ef0f1bd6135))
- *(metrics)* Optimize Redis metrics collection and caching - ([7e0996f](https://github.com/vicanso/zedis/commit/7e0996fc9b250f6fa2de4fca54671630fefe38e4))
- *(redis)* Ignore `role` command error then use standalone mode ([#41](https://github.com/vicanso/zedis/issues/41)) - ([9558c8b](https://github.com/vicanso/zedis/commit/9558c8bcb514e18b673f9608520305c3afe710b3))
- *(redis)* Estimate memory usage for Redis < 4.0 ([#40](https://github.com/vicanso/zedis/issues/40)) - ([85442c4](https://github.com/vicanso/zedis/commit/85442c47dd23a6222d0d147005d493455ba5daa6))
- Optimize slow log display - ([b71d7e0](https://github.com/vicanso/zedis/commit/b71d7e0536db0969b5a276b2b08eb83823f33f96))
- Adjust memory usage for redis < 4.0 - ([8139731](https://github.com/vicanso/zedis/commit/8139731c56656995f8b780961b880b3a9248eec3))

## [0.2.4](https://github.com/vicanso/zedis/compare/v0.2.3..v0.2.4) - 2026-02-15

### ⛰️  Features

- *(keytree)* Support periodic auto-refresh ([#39](https://github.com/vicanso/zedis/issues/39)) - ([d49b58a](https://github.com/vicanso/zedis/commit/d49b58a2345836a4e9c52e05c22aabc3574186e2))
- *(value)* Support configurable auto-refresh for key values ([#39](https://github.com/vicanso/zedis/issues/39)) - ([54064a5](https://github.com/vicanso/zedis/commit/54064a5c4bab4a9d99a8c57c3f9208633d0f6377))

### 🐛 Bug Fixes

- *(kvtable)* Reset state when switching tables - ([bbd7e72](https://github.com/vicanso/zedis/commit/bbd7e725410f81f2b4f95c58cee7dbd6b18d358f))
- *(ui)* Fix blurry windows application icon - ([a20f70e](https://github.com/vicanso/zedis/commit/a20f70ef3ba36b4cb0a854c3c40221aa8b08a65e))
- Fix system language detection - ([d87dcda](https://github.com/vicanso/zedis/commit/d87dcda763eba3a78816b0a2b21f1ece330a57ba))
- Fix read-only permission detection - ([f8622e2](https://github.com/vicanso/zedis/commit/f8622e22020136e159c5ccbba2d0134cd1d1225d))

### 🚜 Refactor

- *(about)* Refine about page - ([39ed6f4](https://github.com/vicanso/zedis/commit/39ed6f4326a57247c0e28f7905894c56bf5c6e7d))
- *(config)* Make session view settings independent of server config - ([dcdc59f](https://github.com/vicanso/zedis/commit/dcdc59f884d430dcc1b79f3e1937258e7419cf32))
- *(keytree)* Refine collapse and multi-selection logic - ([3787d29](https://github.com/vicanso/zedis/commit/3787d29ce4a4635beb1eb73a4dcd16894fa77715))
- *(keytree)* Refine styling - ([7adb6e4](https://github.com/vicanso/zedis/commit/7adb6e411b891fdb329a055e29e297e27a8c9805))
- *(keytree)* Restore search button icon - ([700f020](https://github.com/vicanso/zedis/commit/700f0204fbce7cf6d24fe396d83da59e1c5b9e92))
- *(keytree)* Optimize collapse all logic ([#36](https://github.com/vicanso/zedis/issues/36)) - ([2fccb87](https://github.com/vicanso/zedis/commit/2fccb871a2fd0ef0bc484644e99e89e91f35e22a))
- *(kvtable)* Reuse edit logic for adding kv elements - ([85b2cdd](https://github.com/vicanso/zedis/commit/85b2cdddedb90e93edc202c6da883d1fac62164f))
- *(kvtable)* Refine editor for kv table - ([1438335](https://github.com/vicanso/zedis/commit/1438335954acd1110ee42647f731620d79476e4e))
- *(statusbar)* Optimize status bar layout - ([248843c](https://github.com/vicanso/zedis/commit/248843c86d57e0a97ceacdb02081a91757d75234))
- *(statusbar)* Adjust rendering timing for status bar - ([85fa4f6](https://github.com/vicanso/zedis/commit/85fa4f6f9749b6e35e1cd5c006e3fa0cc0bf6b9a))
- *(ui)* Adjust width and placeholder for ttl input - ([c950d22](https://github.com/vicanso/zedis/commit/c950d22dccf9b575d0ccb80cfe466a27cb40a584))
- Optimize interaction logic for kv table updates - ([eeff799](https://github.com/vicanso/zedis/commit/eeff799e0da627a4557deda5aea62619bce4836d))
- Optimize system language detection logic - ([43d05a5](https://github.com/vicanso/zedis/commit/43d05a5166be6955a7dd20cdcb8ec93f96cddab7))

### 🎨 Styling

- *(ui)* Improve windows icon clarity - ([90be864](https://github.com/vicanso/zedis/commit/90be86461e1521c57b4bdaec0fcbd6bec58a1c22))

### ⚙️ Miscellaneous Tasks

- Adjust winres build - ([c1a8785](https://github.com/vicanso/zedis/commit/c1a87852544fb5b9a47d0b0bfbdcb7b91f9726b9))
- Add nightly release - ([c3beb8b](https://github.com/vicanso/zedis/commit/c3beb8b435d172e4e16f0881bb165db286f82c2e))
- Add nightly release - ([6e7e4aa](https://github.com/vicanso/zedis/commit/6e7e4aaf674b7589c6b842868c8fc9b1cb786597))
- Add nightly release - ([58989ee](https://github.com/vicanso/zedis/commit/58989eea3d026f8adf31ecca52a1fb746d4e0482))

## [0.2.3](https://github.com/vicanso/zedis/compare/v0.2.1..v0.2.3) - 2026-02-07

### ⛰️  Features

- *(keyscan)* Support configuring scan count - ([9118149](https://github.com/vicanso/zedis/commit/911814990676bdfe4b30154c52494a8f59fa75b4))
- *(proto)* Support selecting target message - ([52f34c1](https://github.com/vicanso/zedis/commit/52f34c1b7d4ce435c4e408cfdce1899fc593bd7b))
- *(ssh)* Support ssh-agent authentication ([#29](https://github.com/vicanso/zedis/issues/29)) - ([88e9adb](https://github.com/vicanso/zedis/commit/88e9adb83920d9a48334b9f43cfdccf24c562cfb))
- *(ui)* Add advanced section to redis server config - ([527a049](https://github.com/vicanso/zedis/commit/527a04938a0812cd04128ac971ed527d5abb447c))

### 🐛 Bug Fixes

- *(bytes)* Fix integer overflow ([#30](https://github.com/vicanso/zedis/issues/30)) - ([be9d683](https://github.com/vicanso/zedis/commit/be9d683329fb3ed532993d0d57f486397d8055a3))
- *(cluster)* Fix multi-key deletion - ([ccb5f50](https://github.com/vicanso/zedis/commit/ccb5f50e406c4e7437e1954b578259a2e3842200))
- *(dialog)* Localize confirmation dialog button text - ([a305da4](https://github.com/vicanso/zedis/commit/a305da475f61ac17d40993d1a0bbfb20fe6d487b))
- *(keytree)* Disable delete action in read-only mode - ([9a75fce](https://github.com/vicanso/zedis/commit/9a75fce6de0ced2ab44eb52c57923c9be19e587e))
- *(ssh)* Fix public key path parsing - ([c718c29](https://github.com/vicanso/zedis/commit/c718c299befee16e03fd92bfdeb59f655a7bc1a0))
- *(ssh)* Restrict ssh-agent support to unix platforms ([#29](https://github.com/vicanso/zedis/issues/29)) - ([7d5eb00](https://github.com/vicanso/zedis/commit/7d5eb006a2f1429b825b8190cb5c1f2293cccc1a))
- Fix denial of service via stack exhaustion ([#34](https://github.com/vicanso/zedis/issues/34)) - ([39bef06](https://github.com/vicanso/zedis/commit/39bef061ef473f0748801081a7a29f5f096cb157))

### 🚜 Refactor

- *(config)* Make redis server editor height adaptive - ([289fc26](https://github.com/vicanso/zedis/commit/289fc2683fa1ec77b6cf603399937195d2812ab3))
- *(font)* Prefer Menlo on macOS and Cascadia Code on Windows - ([8a40161](https://github.com/vicanso/zedis/commit/8a401612f60b57ce160785bab776a2d413f28f35))
- *(form)* Show validation error messages - ([13c94d4](https://github.com/vicanso/zedis/commit/13c94d491903961d636e7de11a966bc066f1f528))
- *(keytree)* Optimize show_collapse_keys logic - ([0224196](https://github.com/vicanso/zedis/commit/0224196e08f27014f8defcda7393647cfb50ccb0))
- *(keytree)* Add confirmation dialog for deletion - ([bc61880](https://github.com/vicanso/zedis/commit/bc618806a4313d57b3c87d1c406d205a77033acb))
- *(keytree)* Add cmd-f shortcut to focus search input - ([2fe289d](https://github.com/vicanso/zedis/commit/2fe289dd1646de920251c247b185070b99aecda4))
- *(keytree)* Highlight multi-select button when active - ([ec5af84](https://github.com/vicanso/zedis/commit/ec5af8400ddec9d46a7ffb9dbb3ce10b02841c3e))
- *(notification)* Handle notifications as global events - ([1ba78c6](https://github.com/vicanso/zedis/commit/1ba78c62c2a5e025379491cb7926c22f63e5bdcc))
- *(proto)* Enhance editor functionality - ([5eb4cbc](https://github.com/vicanso/zedis/commit/5eb4cbc05ab14b9132df67b1da153b5d1426c6de))
- *(redis)* Adjust timeout handling - ([a60a9d6](https://github.com/vicanso/zedis/commit/a60a9d61ffe416aa0187acf9f0e7ec41b105b21b))
- *(server)* Handle server events as global events - ([1550116](https://github.com/vicanso/zedis/commit/1550116ba813e53b385814f68cbe81e33bd77e3f))

### ⚙️ Miscellaneous Tasks

- *(cargo)* Rename package to zedis-gui - ([946fe5a](https://github.com/vicanso/zedis/commit/946fe5a2951c077fb529bc3c2713c6fb32426935))
- *(ci)* Add support for windows aarch64 - ([70d3205](https://github.com/vicanso/zedis/commit/70d3205535599d9190d71b825e7e1cd07cca8edc))
- *(ci)* Add support for linux aarch64 - ([432b2c3](https://github.com/vicanso/zedis/commit/432b2c391b61e8117e71c0233dc619b4608b15f1))
- *(ci)* Add support for linux aarch64 - ([29f07ee](https://github.com/vicanso/zedis/commit/29f07eeb124fc4f8bc16925236ecc6bbccf0810f))
- *(ci)* Add support for Windows aarch64 - ([36d9fcd](https://github.com/vicanso/zedis/commit/36d9fcd6b9dbe77919c3e0ee2c742871fc949020))
- *(ci)* Adjust rust cache key - ([1b0757c](https://github.com/vicanso/zedis/commit/1b0757cd790444f4e267875bc54eae33ff573cca))
- *(ci)* Downgrade build runner to ubuntu-22.04 ([#33](https://github.com/vicanso/zedis/issues/33)) - ([d66483d](https://github.com/vicanso/zedis/commit/d66483d17485b1fc0f45a7add034e5e80dc11b30))
- *(ci)* Downgrade build runner to ubuntu-20.04 ([#33](https://github.com/vicanso/zedis/issues/33)) - ([c812c92](https://github.com/vicanso/zedis/commit/c812c92dd5f5d80eaf26c34a74d8b3531954b670))
- *(ci)* Downgrade build runner to ubuntu-20.04 ([#33](https://github.com/vicanso/zedis/issues/33)) - ([b41e22b](https://github.com/vicanso/zedis/commit/b41e22b03ab1456957617fcfa9d79edf9fa9beaa))
- Version 0.2.2 - ([899997c](https://github.com/vicanso/zedis/commit/899997c4ce46defddcf03ca2c9b28ece2223e610))
- Add debug log - ([db31b34](https://github.com/vicanso/zedis/commit/db31b343bdf008f4dbb04ec1a651c5564ff99007))

## [0.2.2](https://github.com/vicanso/zedis/compare/v0.2.1..v0.2.2) - 2026-02-07

### ⛰️  Features

- *(keyscan)* Support configuring scan count - ([9118149](https://github.com/vicanso/zedis/commit/911814990676bdfe4b30154c52494a8f59fa75b4))
- *(proto)* Support selecting target message - ([52f34c1](https://github.com/vicanso/zedis/commit/52f34c1b7d4ce435c4e408cfdce1899fc593bd7b))
- *(ssh)* Support ssh-agent authentication ([#29](https://github.com/vicanso/zedis/issues/29)) - ([88e9adb](https://github.com/vicanso/zedis/commit/88e9adb83920d9a48334b9f43cfdccf24c562cfb))
- *(ui)* Add advanced section to redis server config - ([527a049](https://github.com/vicanso/zedis/commit/527a04938a0812cd04128ac971ed527d5abb447c))

### 🐛 Bug Fixes

- *(bytes)* Fix integer overflow ([#30](https://github.com/vicanso/zedis/issues/30)) - ([be9d683](https://github.com/vicanso/zedis/commit/be9d683329fb3ed532993d0d57f486397d8055a3))
- *(cluster)* Fix multi-key deletion - ([ccb5f50](https://github.com/vicanso/zedis/commit/ccb5f50e406c4e7437e1954b578259a2e3842200))
- *(ssh)* Restrict ssh-agent support to unix platforms ([#29](https://github.com/vicanso/zedis/issues/29)) - ([7d5eb00](https://github.com/vicanso/zedis/commit/7d5eb006a2f1429b825b8190cb5c1f2293cccc1a))

### 🚜 Refactor

- *(config)* Make redis server editor height adaptive - ([289fc26](https://github.com/vicanso/zedis/commit/289fc2683fa1ec77b6cf603399937195d2812ab3))
- *(font)* Prefer Menlo on macOS and Cascadia Code on Windows - ([8a40161](https://github.com/vicanso/zedis/commit/8a401612f60b57ce160785bab776a2d413f28f35))
- *(form)* Show validation error messages - ([13c94d4](https://github.com/vicanso/zedis/commit/13c94d491903961d636e7de11a966bc066f1f528))
- *(keytree)* Highlight multi-select button when active - ([ec5af84](https://github.com/vicanso/zedis/commit/ec5af8400ddec9d46a7ffb9dbb3ce10b02841c3e))
- *(notification)* Handle notifications as global events - ([1ba78c6](https://github.com/vicanso/zedis/commit/1ba78c62c2a5e025379491cb7926c22f63e5bdcc))
- *(proto)* Enhance editor functionality - ([5eb4cbc](https://github.com/vicanso/zedis/commit/5eb4cbc05ab14b9132df67b1da153b5d1426c6de))
- *(redis)* Adjust timeout handling - ([a60a9d6](https://github.com/vicanso/zedis/commit/a60a9d61ffe416aa0187acf9f0e7ec41b105b21b))
- *(server)* Handle server events as global events - ([1550116](https://github.com/vicanso/zedis/commit/1550116ba813e53b385814f68cbe81e33bd77e3f))

### ⚙️ Miscellaneous Tasks

- *(cargo)* Rename package to zedis-gui - ([946fe5a](https://github.com/vicanso/zedis/commit/946fe5a2951c077fb529bc3c2713c6fb32426935))
- *(ci)* Adjust rust cache key - ([1b0757c](https://github.com/vicanso/zedis/commit/1b0757cd790444f4e267875bc54eae33ff573cca))
- *(ci)* Downgrade build runner to ubuntu-22.04 ([#33](https://github.com/vicanso/zedis/issues/33)) - ([d66483d](https://github.com/vicanso/zedis/commit/d66483d17485b1fc0f45a7add034e5e80dc11b30))
- *(ci)* Downgrade build runner to ubuntu-20.04 ([#33](https://github.com/vicanso/zedis/issues/33)) - ([c812c92](https://github.com/vicanso/zedis/commit/c812c92dd5f5d80eaf26c34a74d8b3531954b670))
- *(ci)* Downgrade build runner to ubuntu-20.04 ([#33](https://github.com/vicanso/zedis/issues/33)) - ([b41e22b](https://github.com/vicanso/zedis/commit/b41e22b03ab1456957617fcfa9d79edf9fa9beaa))
- Add debug log - ([db31b34](https://github.com/vicanso/zedis/commit/db31b343bdf008f4dbb04ec1a651c5564ff99007))

## [0.2.1](https://github.com/vicanso/zedis/compare/v0.1.9..v0.2.1) - 2026-01-31

### ⛰️  Features

- *(cli)* Support redis command completion - ([019f38a](https://github.com/vicanso/zedis/commit/019f38a791651f063843e2568e3797dd6fbc8726))
- *(key)* Support batch deletion of keys ([#25](https://github.com/vicanso/zedis/issues/25)) - ([4c531f2](https://github.com/vicanso/zedis/commit/4c531f2019c3918077658cf23a9b0f3280fe87b3))
- *(search)* Support clearing search history - ([a0dce97](https://github.com/vicanso/zedis/commit/a0dce9790d02b6b088b795dafddaf2aa2d799b9d))
- Support proto parsing - ([c921d82](https://github.com/vicanso/zedis/commit/c921d829492afed3ab1eea5851c77bc90fad34c6))
- Support specifying run mode - ([293b9c9](https://github.com/vicanso/zedis/commit/293b9c9f80fd332c37ae551bdfeb5c4661241e24))

### 🐛 Bug Fixes

- *(cli)* Make command matching case-insensitive - ([3e63989](https://github.com/vicanso/zedis/commit/3e63989472d380024105721f5ec7ff6ba0c5ecff))
- *(config)* Correct default value for proto server - ([2e62259](https://github.com/vicanso/zedis/commit/2e6225968d5860bda94761bbb8fd4335ab2e7cba))
- *(keytree)* Fix read-only mode toggle - ([e51e984](https://github.com/vicanso/zedis/commit/e51e984b5db3474057615400363ad5328bd006b4))
- *(log)* Filter error messages by current server - ([0830f5d](https://github.com/vicanso/zedis/commit/0830f5dd4dcaf173f635bd8679843f75f93817cf))
- *(sentinel)* Fix master name of sentinel mode - ([fcca322](https://github.com/vicanso/zedis/commit/fcca322fc8d90999b38ce253de58d785b0ea12a7))

### 🚜 Refactor

- *(db)* Use separate redb path for development - ([4d29ca7](https://github.com/vicanso/zedis/commit/4d29ca783405dcb3b714df9dbfffb9ed7efabd3c))
- *(editor)* Use code editor for hash value editing - ([e286464](https://github.com/vicanso/zedis/commit/e286464e1efc673d0f4ce8b21c27a3a157c83815))
- *(editor)* Optimize hash editor interface - ([29e88a4](https://github.com/vicanso/zedis/commit/29e88a4bdb408f4d2ee2b5ccac0641d74e8c89f3))
- *(proto)* Improve auto-detection logic - ([791c4ae](https://github.com/vicanso/zedis/commit/791c4aed8e06644add4750647a810be70e64d488))
- *(ui)* Add tooltip for multi-select mode - ([c0e6dfd](https://github.com/vicanso/zedis/commit/c0e6dfd2b618be78011ab93603674ade183e4dea))
- *(ui)* Optimize layout of form action buttons - ([f8f42a3](https://github.com/vicanso/zedis/commit/f8f42a3e17028f8097537e8fe75884d68c9c6752))

### ⚙️ Miscellaneous Tasks

- Version 0.2.0 - ([3ff5390](https://github.com/vicanso/zedis/commit/3ff5390fd5d43a8590e187cbbc2f1a363ef0dac0))
- Notarize and staple app - ([b24ba3d](https://github.com/vicanso/zedis/commit/b24ba3d2437340ed310e4d7f9c7767aaed7f738d))
- Upgrade rust toolchain to 1.93.0 and update deps - ([f9aa1d2](https://github.com/vicanso/zedis/commit/f9aa1d2f75fc423f56d9ecd1153af87af13cb117))

## [0.2.0](https://github.com/vicanso/zedis/compare/v0.1.9..v0.2.0) - 2026-01-31

### ⛰️  Features

- *(cli)* Support redis command completion - ([019f38a](https://github.com/vicanso/zedis/commit/019f38a791651f063843e2568e3797dd6fbc8726))
- *(key)* Support batch deletion of keys ([#25](https://github.com/vicanso/zedis/issues/25)) - ([4c531f2](https://github.com/vicanso/zedis/commit/4c531f2019c3918077658cf23a9b0f3280fe87b3))
- *(search)* Support clearing search history - ([a0dce97](https://github.com/vicanso/zedis/commit/a0dce9790d02b6b088b795dafddaf2aa2d799b9d))
- Support proto parsing - ([c921d82](https://github.com/vicanso/zedis/commit/c921d829492afed3ab1eea5851c77bc90fad34c6))
- Support specifying run mode - ([293b9c9](https://github.com/vicanso/zedis/commit/293b9c9f80fd332c37ae551bdfeb5c4661241e24))

### 🐛 Bug Fixes

- *(cli)* Make command matching case-insensitive - ([3e63989](https://github.com/vicanso/zedis/commit/3e63989472d380024105721f5ec7ff6ba0c5ecff))
- *(keytree)* Fix read-only mode toggle - ([e51e984](https://github.com/vicanso/zedis/commit/e51e984b5db3474057615400363ad5328bd006b4))
- *(log)* Filter error messages by current server - ([0830f5d](https://github.com/vicanso/zedis/commit/0830f5dd4dcaf173f635bd8679843f75f93817cf))
- *(sentinel)* Fix master name of sentinel mode - ([fcca322](https://github.com/vicanso/zedis/commit/fcca322fc8d90999b38ce253de58d785b0ea12a7))

### 🚜 Refactor

- *(db)* Use separate redb path for development - ([4d29ca7](https://github.com/vicanso/zedis/commit/4d29ca783405dcb3b714df9dbfffb9ed7efabd3c))
- *(editor)* Use code editor for hash value editing - ([e286464](https://github.com/vicanso/zedis/commit/e286464e1efc673d0f4ce8b21c27a3a157c83815))
- *(editor)* Optimize hash editor interface - ([29e88a4](https://github.com/vicanso/zedis/commit/29e88a4bdb408f4d2ee2b5ccac0641d74e8c89f3))
- *(proto)* Improve auto-detection logic - ([791c4ae](https://github.com/vicanso/zedis/commit/791c4aed8e06644add4750647a810be70e64d488))
- *(ui)* Add tooltip for multi-select mode - ([c0e6dfd](https://github.com/vicanso/zedis/commit/c0e6dfd2b618be78011ab93603674ade183e4dea))
- *(ui)* Optimize layout of form action buttons - ([f8f42a3](https://github.com/vicanso/zedis/commit/f8f42a3e17028f8097537e8fe75884d68c9c6752))

### ⚙️ Miscellaneous Tasks

- Notarize and staple app - ([b24ba3d](https://github.com/vicanso/zedis/commit/b24ba3d2437340ed310e4d7f9c7767aaed7f738d))
- Upgrade rust toolchain to 1.93.0 and update deps - ([f9aa1d2](https://github.com/vicanso/zedis/commit/f9aa1d2f75fc423f56d9ecd1153af87af13cb117))

## [0.1.9](https://github.com/vicanso/zedis/compare/v0.1.8..v0.1.9) - 2026-01-23

### ⛰️  Features

- *(config)* Support connection and response timeouts - ([3a7e2c7](https://github.com/vicanso/zedis/commit/3a7e2c7967969227826553444006632cc2223207))
- *(connection)* Periodically prune idle connections - ([52775e9](https://github.com/vicanso/zedis/commit/52775e9104cff9e2c9821c3b3f0d5ffdbd853f1b))
- *(connection)* Support temporarily toggling read-only mode - ([f61930b](https://github.com/vicanso/zedis/commit/f61930bb467635afa2749961345e613f00d8a3ed))
- *(editor)* Support read-only mode - ([95d1ba0](https://github.com/vicanso/zedis/commit/95d1ba0e7237b0ccec41fbe10362f994802454eb))
- *(keytree)* Support search history - ([8ee5460](https://github.com/vicanso/zedis/commit/8ee5460eea5cb38bbd11c3ea2a80ef0d67f88cc0))
- *(keytree)* Disable new button in read-only mode - ([6077a63](https://github.com/vicanso/zedis/commit/6077a6322d75f8faa569107731fb56cdf16ff6fd))
- *(redis)* Use MEMORY USAGE to query value memory ([#21](https://github.com/vicanso/zedis/issues/21)) - ([81491ee](https://github.com/vicanso/zedis/commit/81491eea711881d4d09cb5698388daa5d9e36573))
- *(ssh)* Support tunnel for cluster ([#17](https://github.com/vicanso/zedis/issues/17)) - ([6398c92](https://github.com/vicanso/zedis/commit/6398c92d069874e5c3ca4f972c7cb04b4fc33efa))
- *(ssh)* Support tunnel for Standalone and Sentinel ([#17](https://github.com/vicanso/zedis/issues/17)) - ([c207a94](https://github.com/vicanso/zedis/commit/c207a94e7e2d956fea6e814850040637ff1649a1))
- *(ui)* Add skeleton loading for key tree ([#19](https://github.com/vicanso/zedis/issues/19)) - ([97a0f83](https://github.com/vicanso/zedis/commit/97a0f83e5dd78c7e4ee9ebf7c6452a632ae3cd59))

### 🐛 Bug Fixes

- *(bytes)* Fix incorrect key memory calculation - ([bccd5fe](https://github.com/vicanso/zedis/commit/bccd5fee57c4c3afa066d66aba034a253b871c02))
- *(config)* Fix global config cache - ([c977931](https://github.com/vicanso/zedis/commit/c977931e15580c96e20bfee57954c2d253924cf8))
- *(ui)* Fix directory tree toggle icon - ([2c8fffb](https://github.com/vicanso/zedis/commit/2c8fffb71eb300cd92fb2eb36c5cfc4b49af940c))
- *(ui)* Shorten text display to fix layout ([#20](https://github.com/vicanso/zedis/issues/20)) - ([c9765e5](https://github.com/vicanso/zedis/commit/c9765e580567a9b5fab296491e1ab2bc26ccfc3b))
- Fix clippy error - ([e1c4d68](https://github.com/vicanso/zedis/commit/e1c4d683ed3cf1ec37d58abfbca55e5e193a2f9e))

### 🚜 Refactor

- *(client)* Use config hash as cache key - ([c2c8d76](https://github.com/vicanso/zedis/commit/c2c8d76c6c1712c056386f0f18d2054f7141eb21))
- *(config)* Organize redis server config into tabs - ([4a7035b](https://github.com/vicanso/zedis/commit/4a7035b42ed1d10955e527be996adace6cfe827c))
- *(config)* Add global cache for redis server configs - ([4cd4d07](https://github.com/vicanso/zedis/commit/4cd4d074213a49577f299f51f840b6f44424a238))
- *(connection)* Optimize connection reuse - ([e60b5a9](https://github.com/vicanso/zedis/commit/e60b5a99eea0e8deeb29e28aaf6eb8a7ba7166d8))
- *(editor)* Optimize redis-cli shortcuts - ([b499b3f](https://github.com/vicanso/zedis/commit/b499b3f215b81d75dc49d4f813ade6e52e18d7f6))
- *(log)* Enhance startup logs with os, git hash, and version - ([9ed10fd](https://github.com/vicanso/zedis/commit/9ed10fd802a2d8a69a3f69aad31de65b96c2bf23))
- *(ssh)* Optimize connection health check - ([1863e8f](https://github.com/vicanso/zedis/commit/1863e8fd73672e20483a3eac0593ce53cc51525f))
- *(ssh)* Enforce ssh host key checking for tunnels - ([c6a8303](https://github.com/vicanso/zedis/commit/c6a8303361c88a207eec34eb1ee5146eccc7192e))
- *(ssh)* Support `~` in file paths - ([80aef95](https://github.com/vicanso/zedis/commit/80aef95f1f9d83eb85eca11ab88172122dd71997))
- *(table)* Adjust hash table column widths - ([e08a1bc](https://github.com/vicanso/zedis/commit/e08a1bc1d5c682fd2da0574320a95df023832357))

### 📚 Documentation

- *(readme)* Add arch linux installation instructions ([#24](https://github.com/vicanso/zedis/issues/24)) - ([d021b4e](https://github.com/vicanso/zedis/commit/d021b4e576a9d633fa71a146702a778989da49cf))
- *(readme)* Add windows installation instructions ([#23](https://github.com/vicanso/zedis/issues/23)) - ([c91715f](https://github.com/vicanso/zedis/commit/c91715f336d69bc5919544fed5b69d593892bf4c))
- Update feature list with ssh and tls support - ([387e924](https://github.com/vicanso/zedis/commit/387e92429771161c984461f40e0e400f73a7da65))

### ⚙️ Miscellaneous Tasks

- Add clippy - ([7e29082](https://github.com/vicanso/zedis/commit/7e29082d5b5345825916d97757184c548b1ab04a))
- Add typeos - ([dbff453](https://github.com/vicanso/zedis/commit/dbff45378a8e890b9d74490447de17b1637d9d81))

## [0.1.8](https://github.com/vicanso/zedis/compare/v0.1.7..v0.1.8) - 2026-01-15

### ⛰️  Features

- *(cli)* Support redis-cli style interactive mode ([#14](https://github.com/vicanso/zedis/issues/14)) - ([2c36916](https://github.com/vicanso/zedis/commit/2c369163bad518a40c9e57c30525bb1226e16fd3))
- *(connection)* Support insecure tls mode (skip certificate verification) ([#12](https://github.com/vicanso/zedis/issues/12)) - ([95c25cd](https://github.com/vicanso/zedis/commit/95c25cdcc46aadb5a3c1b22dbd0387ef02ca20d6))
- *(connection)* Implement full tls support (standard tls  & mTls) ([#12](https://github.com/vicanso/zedis/issues/12)) - ([3cfa099](https://github.com/vicanso/zedis/commit/3cfa099bfb7e2f0e5c0610966523dbb8f19638c1))
- *(json)* Support json truncated format - ([be70525](https://github.com/vicanso/zedis/commit/be705255fee09126fd1e10babb30cdce2adfa83d))
- *(value)* Support lz4 and snappy formats - ([6c9b598](https://github.com/vicanso/zedis/commit/6c9b598a353527346ed3d25a7aee286448062883))

### 🐛 Bug Fixes

- *(filter)* Fix display logic for keyword filtering - ([a56e526](https://github.com/vicanso/zedis/commit/a56e5265edc1e3732b04556f763b7c8a39ad4225))
- *(keytree)* Reset state on database switch - ([24d72b7](https://github.com/vicanso/zedis/commit/24d72b798a7ecee57533ad57431b32f1e59103ab))
- *(ui)* Align dialog button order with os standards - ([cdd90fe](https://github.com/vicanso/zedis/commit/cdd90feb0c9b27d431af8e6306cf4af86ea45a61))

### 🚜 Refactor

- *(editor)* Make hotkeys global within the editor - ([f3a603d](https://github.com/vicanso/zedis/commit/f3a603d4e7c4de84ea90fcfb4463138e3e11ebd8))
- *(editor)* Improve ttl display format - ([c99b7a8](https://github.com/vicanso/zedis/commit/c99b7a8c7dccf083a379b9a28c9cee222e3b7691))
- *(editor)* Optimize type auto-detection for bytes - ([39a68ab](https://github.com/vicanso/zedis/commit/39a68abb942c0ad469d119acbb54fb23f80c5d59))
- *(editor)* Support configuring max length for json string values - ([f7863f4](https://github.com/vicanso/zedis/commit/f7863f4c9792c3cc7601c6160f787a1df3380c0b))

### ⚙️ Miscellaneous Tasks

- *(linux)* Update build script - ([0e2d887](https://github.com/vicanso/zedis/commit/0e2d887a950944e9027125d121525ebe6bfe0f8e))
- *(linux)* Make binary executable - ([b08b791](https://github.com/vicanso/zedis/commit/b08b79106ed7b66dbc7cc528cdb44685946fcb26))
- *(macos)* Build both aarch64 and x86_64 targets - ([bd0d77c](https://github.com/vicanso/zedis/commit/bd0d77c7820a325c1bc76e1ae92d1dba4a0c17dd))

## [0.1.6](https://github.com/vicanso/zedis/compare/v0.1.5..v0.1.6) - 2026-01-10

### ⛰️  Features

- *(connection)* Support tls connection ([#12](https://github.com/vicanso/zedis/issues/12)) - ([818c64e](https://github.com/vicanso/zedis/commit/818c64ebc89ef0cdd8819b5f43db961d5ebf63fc))
- *(db)* Support database selection - ([896c33e](https://github.com/vicanso/zedis/commit/896c33ede689f6d8f9f77d5f534c256dab8b8f66))

### 🐛 Bug Fixes

- *(linux)* Fix crash when window opens ([#10](https://github.com/vicanso/zedis/issues/10)) - ([117c23a](https://github.com/vicanso/zedis/commit/117c23aba544b8dc699a87223f958f36083e2dd2))

### 🚜 Refactor

- *(status-bar)* Reset status bar on database switch - ([cc9f11a](https://github.com/vicanso/zedis/commit/cc9f11ad6bbb46281fef42bde53e246c7fd43418))
- *(tree)* Improve select and confirm event handling - ([9c09587](https://github.com/vicanso/zedis/commit/9c095874af9b3cf17b1f338a5540cada2d886e58))

### 📚 Documentation

- Add Homebrew installation guide ([#8](https://github.com/vicanso/zedis/issues/8)) - ([7af91a5](https://github.com/vicanso/zedis/commit/7af91a55d964a5f9361c4981a0a832707ff2dd13))
- Update readme - ([6c0b20a](https://github.com/vicanso/zedis/commit/6c0b20a6f11f17ee42a707d4bb337debd1e552a5))

### ⚙️ Miscellaneous Tasks

- *(flatpak)* Add initial configuration (untested) - ([521b117](https://github.com/vicanso/zedis/commit/521b117d930b936f7afdc0ef0a51c9072359672f))
- *(linux)* Install appimagetool and update build config - ([095f502](https://github.com/vicanso/zedis/commit/095f5026b6eb1f6fb4c3d5b40ceae165f3aa0fbc))
- *(linux)* Add app image build support - ([ae1aedf](https://github.com/vicanso/zedis/commit/ae1aedfdf2a911df3d0ef9d15a84ced5c155cffa))

## [0.1.6](https://github.com/vicanso/zedis/compare/v0.1.5..v0.1.6) - 2026-01-07

### ⛰️  Features

- *(auth)* Add username support for Redis 6.0+ - ([e8497a0](https://github.com/vicanso/zedis/commit/e8497a06666661bcda585d014dc1acfcccd8845d))
- *(config)* Store max key tree depth - ([1a6a6d7](https://github.com/vicanso/zedis/commit/1a6a6d70526dcc7ffaca90f9f5691c4528e9c2c4))
- *(connection)* Support redis:// connection strings - ([b80019c](https://github.com/vicanso/zedis/commit/b80019c9fc7b2433b7cd03512acc3dcfccbac438))
- *(editor)* Add shortcut to update ttl - ([77b119a](https://github.com/vicanso/zedis/commit/77b119afab7de443e9256402142d37dd623f87b8))
- *(keys)* Add shortcut to create new key - ([470e010](https://github.com/vicanso/zedis/commit/470e01089898267389de24a0ae0fceda4eacf909))
- *(tree)* Support keyboard navigation - ([a3db054](https://github.com/vicanso/zedis/commit/a3db054cfbe4852cdd18e155a4a1bb7128c26797))
- *(tree)* Support custom key separator - ([c4a3d78](https://github.com/vicanso/zedis/commit/c4a3d783d94f1c15683a089c5da2a93f28b8d7e9))
- *(tree)* Support setting max display depth - ([2d63d49](https://github.com/vicanso/zedis/commit/2d63d495dc8154f6cd772b068e7b0869e213cfe6))
- *(ui)* Support global font size setting - ([ef44c6f](https://github.com/vicanso/zedis/commit/ef44c6f27c8fe748961070888e9c37b206fd1937))
- *(ui)* Apply font size setting to key tree, editor, and table - ([a17f56e](https://github.com/vicanso/zedis/commit/a17f56e94f8edc68fa3bb14964ed7fee25ecd20d))
- Support keyboard shortcuts in editor - ([f8616c6](https://github.com/vicanso/zedis/commit/f8616c6c9a4fd61c7a6b46084a6e734cadca45e3))
- Support collapsing all expanded keys - ([63c35e3](https://github.com/vicanso/zedis/commit/63c35e332e5348f30d797df98e883fd53d70267a))

### 🐛 Bug Fixes

- *(tree)* Reset state on connection switch - ([62e4cf9](https://github.com/vicanso/zedis/commit/62e4cf9ab7a19db32ba6094748acc669fd85305d))

### 🚜 Refactor

- *(ui)* Optimize flex layout for resizable panel - ([2f1e560](https://github.com/vicanso/zedis/commit/2f1e560ee77f3e0ced4efcc819cf3eb492dff9ef))
- Limit key tree expansion to 5 levels - ([c689009](https://github.com/vicanso/zedis/commit/c6890095bb87c43dc4d2b3988b8f71ea0765732d))
- Adjust key fill function - ([e7ea850](https://github.com/vicanso/zedis/commit/e7ea85074536ac343561fd17ed8afddcd75a1b69))
- Adjust collapse all key function - ([e99b3cf](https://github.com/vicanso/zedis/commit/e99b3cfa9961ed4ce0b4ae8c27168c0d0b62c018))
- Adjust folder and file order - ([da448e7](https://github.com/vicanso/zedis/commit/da448e72e7d887b4b4bef5d081bbef2c1f104bd7))
- Improve the performance of key tree - ([787f1e3](https://github.com/vicanso/zedis/commit/787f1e39556524e2df5c58ee690b443b434cd697))

### 📚 Documentation

- *(readme)* Clarify that PRs are not currently accepted - ([ba6607b](https://github.com/vicanso/zedis/commit/ba6607bc32fc33a3ecc04c86a5fb53fade03a08b))
- Update readme - ([37ff13d](https://github.com/vicanso/zedis/commit/37ff13dc72970e9b7763fbce4c76e8efff72ab57))

### ⚙️ Miscellaneous Tasks

- *(release)* Adjust app store build - ([b0ab723](https://github.com/vicanso/zedis/commit/b0ab72332d35e1637e9f18a6f6e7fe4de4138970))
- *(windows)* Add application icon - ([8089db8](https://github.com/vicanso/zedis/commit/8089db8399cd3bf5c31b71a474f3b57a067f6cf0))

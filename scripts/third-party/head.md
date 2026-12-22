# Third-party notices

This file ships with the source and installers. RustDev itself is licensed under **MIT OR Apache-2.0** (see `LICENSE-MIT`, `LICENSE-APACHE`); below are the third-party software distributed with release artifacts and their licenses.

| Part | Scope | Source |
|---|---|---|
| Mermaid and its dependencies | Diagram preview script built into the host desktop UI | Section 1 below (including dependency list 1.1) |
| Rust dependencies | Rust core of server, host and app | Section 2 below, generated per release platform by `scripts/gen-third-party.sh` (`cargo about`) |
| Flutter / Dart dependencies | Android app | "Account → Open source licenses" page in the app, collected by Flutter; the Rust part is merged into that page too |

**How to update**: after dependencies change, run `./scripts/gen-third-party.sh` and commit the result. CI does not check it is current; it must be regenerated before a release.

## 1. Mermaid

`crates/rd-host-ui/assets/mermaid.min.js` in the source is used for local Markdown diagram preview. Upstream: [mermaid-js/mermaid](https://github.com/mermaid-js/mermaid), corresponding to the [11.17.2 release license](https://github.com/mermaid-js/mermaid/blob/mermaid%4011.17.2/LICENSE).

`mermaid.min.js` is an esbuild bundle that also embeds other JavaScript libraries. **Those whose copyright banner survived in the bundle, and can therefore be confirmed**, are:

| Library | Version | License (per banner in the bundle) | Copyright |
|---|---|---|---|
| DOMPurify | 3.4.12 | Apache-2.0 and MPL-2.0 (either may be chosen; the banner says “Apache license 2.0 and Mozilla Public License 2.0”) | Cure53 and other contributors |
| lodash-es | 4.18.1 | MIT | OpenJS Foundation and other contributors |
| Underscore.js (which lodash is based on) | 1.8.3 | MIT | Jeremy Ashkenas, DocumentCloud and Investigative Reporters & Editors |
| Promises/A+ Thenable embedded in Cytoscape | 1.1.1 | MIT | 2013-2014 Ralf S. Engelschall |
| Event object embedded in Cytoscape (taken from jQuery) | — | MIT | The jQuery project |
| Bezier curve generator | — | MIT | Gaetan Renaudeau |
| Runge-Kutta spring physics function (adapted from Framer.js) | — | MIT | Koen Bok |

Banners of the other modules were stripped during bundling, so what was actually included cannot be confirmed one by one from the bundle. Section 1.1 below therefore lists **all production dependencies** of `mermaid@11.17.2` on npm (including transitive ones; more than is actually bundled, erring on the side of inclusion), with license texts taken from the files shipped in each package.

Below is the license of Mermaid itself; the MIT entries in the table above have the same terms, with the copyright holders listed in the table.

The MIT License (MIT)

Copyright (c) 2014 - 2022 Knut Sveidqvist

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.


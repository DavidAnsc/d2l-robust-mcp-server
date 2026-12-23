# Rust trial results (23 December 2026)

**Status: go on all four criteria. It also builds and runs on Linux ARM. Still to do: a run on a real Raspberry Pi.**

Measured on an Apple silicon Mac, against a fresh build of the TypeScript server at `8357e12`.
Everything was run once, so read small differences as noise.

## Memory: pass

Resident memory in MB. Target: under 30 after 100 requests.

| | Start | After 100 `tools/list` |
|---|---|---|
| TypeScript | 93 | 177 |
| TypeScript with `--max-semi-space-size=1 --optimize-for-size` | 80 | 95 |
| Rust | 8 | 10 |

The trial has stub tools, so the finished port will use somewhat more.

| PDF | TypeScript peak | Rust (PDFium) peak | Rust 4 s later |
|---|---|---|---|
| Generated, 300 pages, 1.6 MB | 245 | 26 | 26 |
| Paper, 77 pages, 13.7 MB | 285 | 99 | 100 |

Rust also keeps the memory after a big PDF, so reading PDFs in a short-lived process is still worth doing.

## PDF text: pass, with PDFium

Words matching the TypeScript text over 352 pages of 9 PDFs. The generated 300-page file
(100% for all three) is left out, and a scanned one has no text in any version.

| | Typical page | Pages under 95% | Opened, of 15 damaged files |
|---|---|---|---|
| `pdfium-render` | 100.0% | 18 | 9 (same as TypeScript) |
| `pdf-extract` | 99.7% | 21 | 0, with 3 crashes |
| `pdf_oxide` | 98.6% | 36 | 8 |

- The typical page of `twocol.pdf` is 98.5%, just under the 99% target. Its characters match; the spacing differs.
- The low pages checked are mostly spacing. PDFium is often better: `JOHN` where TypeScript gives `J OHN`,
  and dot leaders kept together. In places it is worse, joining words inside figures (`beperfect`).
- PDFium marks a hyphen at a line end with U+0002. `pdf.rs` turns that back into a hyphen.
- It needs a 7 MB library file beside the program. The trial used `bblanchon/pdfium-binaries` chromium/8230.

## Tool list: pass

All 50 tools, and the `initialize` reply, equal the TypeScript server's.

`rmcp` answers 403 to any host name but localhost by default. That would have locked out every
user on a public address, so it is turned off and the token check covers every request.

## Saved login: pass

Run on a copy of a live login that the TypeScript version had saved, with no sign-in:

1. Rust opened it, captured the token, and `whoami` answered 200.
2. TypeScript then worked on the same copy, so switching back is safe.
3. Rust worked again after that.
4. With Chrome's own cookie store removed from the copy, Rust restored all 86 cookies from
   `d2l-mcp-cookies.json` and still got a token.

This was on a Mac with one school. Google sign-in was not part of the trial, and neither was a
profile on a Raspberry Pi.

## Raspberry Pi: pass in a virtual machine, not yet on a Pi

Built and run on Debian 12 (Bookworm) on ARM, the base of Raspberry Pi OS, in Colima on the Mac.

- The release build took about 2 minutes on 6 cores. The stripped program is 19 MB, plus 8 MB for PDFium.
- It needs glibc 2.35 or later. Bookworm has 2.36; Bullseye (2.31) is too old for this build.
- Text from the 4 PDFs tried is byte for byte the same as on the Mac.
- Memory: 8 MB at start, 9 MB after 100 `tools/list`, 19 MB peak on the 300-page PDF, 74 MB on the 13.7 MB one.
- Debian's Chromium 156 and its chromedriver open the profile. A saved cookie was restored, kept
  and read back on the next run.

There are no chromedriver downloads for Linux on ARM, so `login.rs` uses `/usr/bin/chromedriver`
there, as the TypeScript version does. Chromium needed `--no-sandbox` because containers block its
sandbox; that is not expected on a normal Pi.

Not covered: a real Pi's speed, a live login on Linux, and swapping between TypeScript and Rust there.

## Repeating it

`D2L_SESSION_PATH` must be a copy of the profile, never the original.

```bash
cargo run --release -- pdf pdfium file.pdf    # needs PDFIUM_LIB
cargo run --release -- serve tools.json init.json   # needs D2L_HTTP_TOKEN
cargo run --release -- login                  # needs D2L_SESSION_PATH
```

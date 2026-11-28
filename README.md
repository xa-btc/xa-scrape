# XA Scrape

Capture public X posts without signing in, browse them offline, and watch for possible deletions. XA Scrape runs in a single Windows desktop window.

![XA Scrape archive with a selected lunar photograph, post filters, and PNG export controls](docs/screenshots/archive.png)

## First capture

1. Launch **XA Scrape.exe** from a writable folder. In **Scan**, enter a handle, profile URL, or post URL and click **Scan and save**. The default covers the last 30 UTC calendar days. For older posts, choose **Fixed date** and use **Collect history** for a watched account. Coverage depends on the public feed.

2. In **Archive**, search or filter by feed, post type, date, or attachments. Select a post to open its original URL, save the card as a PNG, or copy its image. **Highlight card borders** optionally adds post-type colors to exports.

3. In **Media**, click a thumbnail to open its captured post, then click the attachment to enlarge it. Scroll to zoom, drag to pan, and press **Esc** to return.

## Deletion monitoring

Enable **Watch** for a profile in **Accounts**, then choose **Monitor → Start hourly checks**. Keep the app open for scheduled checks. **Check now** runs a single pass. Configure Discord mentions or a Telegram channel under **Alerts** and use **Send test** to verify delivery.

If an account's post count drops without a new wall post, XA Scrape checks recent captures first, then older captures from that author. **Deleted** lists archived posts found unavailable twice at least 59 minutes apart. Telegram can send the saved card and original URL. If the archive cannot explain the full decrease, Monitor shows the unmatched count and suggests a six-month history scan.

<details>
<summary>View the media gallery, captured post, image viewer, and monitor</summary>

| Media gallery | Captured post |
| --- | --- |
| ![Nine captured attachments in the Media grid](docs/screenshots/media.png) | ![Saved lunar field notes with image and clipboard controls](docs/screenshots/captured-post.png) |
| **Image viewer** | **Monitor** |
| ![Lunar photograph enlarged to 117 percent of fit](docs/screenshots/image-viewer.png) | ![Mock count decrease with a suggested history start date](docs/screenshots/monitor.png) |

</details>

## Local data

Captures live in `scans/`, settings and cached media in `monitor-data/`, and exported cards in `exports/`. Open `index.html` for the browser archive. Windows DPAPI protects alert credentials under `%LOCALAPPDATA%/XA Scrape/`. In **Accounts**, toggle **Show in archive** to hide or restore captures. **Ctrl+click** the final **Delete posts** confirmation to remove those post IDs across feeds and skip them in future captures.

## Build

Install stable Rust for Windows MSVC, Visual Studio C++ Build Tools, and the Windows SDK. Run from the project directory in PowerShell.

```powershell
cargo test --release --locked
cargo build --release --locked --bin desktop
Copy-Item target/release/desktop.exe 'XA Scrape.exe'
```

Screenshots use fictional Orbit Desk posts and NASA imagery. The app icon uses the Simple Icons X mark. [NASA Image and Video Library](https://images.nasa.gov/) · [Simple Icons](https://github.com/simple-icons/simple-icons)

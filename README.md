# XA Scrape

Capture public X posts without signing in, browse them offline, and watch for possible deletions. XA Scrape runs in a single Windows desktop window.

![XA Scrape archive with a selected lunar photograph, post filters, and PNG export controls](docs/screenshots/archive.png)

## First capture

1. Launch **XA Scrape.exe** from a writable folder. In **Scan**, enter a handle, profile URL, or post URL and click **Scan and save**. The default covers the last 30 UTC calendar days. For older posts, choose **Fixed date** and use **Collect history** for a watched account. Coverage depends on the public feed.

2. In **Archive**, search or filter by feed, post type, date, or attachments. Select a post to open its original URL, save the card as a PNG, or copy its image. **Highlight card borders** optionally adds post-type colors to exports.

3. In **Media**, click a thumbnail to open its captured post, then click the attachment to enlarge it. Scroll to zoom, drag to pan, and press **Esc** to return.

## How XA Scrape pulls page data

The desktop app makes public HTTP GET requests from Rust. A handle or profile URL selects an RSS feed. A post URL selects a JSON endpoint. The app applies the selected UTC date range locally after receiving the response.

<details>
<summary>Exact requests, pagination, and saved fields</summary>

| Action | Request and processing |
| --- | --- |
| Scan a profile | Fetch one page from `https://nitter.mizuki.st/{handle}/rss`. Set `XA_X_MIRROR` to override the base URL for profile scans, history and hourly refreshes. A manual profile scan also tries the replies feed when the timeline returns HTTP 404. The parser checks the RSS channel handle, extracts the author and numeric post ID from each item’s status link, and saves the canonical X URL, `pubDate`, `title`, and HTML `description`. |
| Collect history | Start at `https://nitter.mizuki.st/{handle}/rss`, or `/{handle}/with_replies/rss` on the same host when **Include replies** is selected. By default, a first-page connection failure, timeout, HTTP 404, 408, 429 or server error tries the same feed on `nitter.mie.foundation` for scans, history and monitoring. Pagination stays on the mirror that supplied the cursor. Setting `XA_X_MIRROR` pins the provider. If the timeline returns HTTP 404 on its first page, history tries the replies feed and saves its results separately. A 404 on a later page leaves the cursor available for retry. Read the response’s `min-id` header and send its value as `?cursor=...` on the next GET. Each page adds distinct, in-range post IDs and saves the page URL, cursor used, item count, and next cursor under `scans/capture-timeline/` or `scans/capture-with-replies/`. An interrupted scan can resume with the same start date. |
| Scan a post | Fetch `https://api.fxtwitter.com/{handle}/status/{id}`. Verify the returned `tweet.id` and presence of `tweet.text`, then save the `tweet` object with its attachment list. For a reply, the app uses the saved parent ID or looks up the child’s `replying_to_status` at `https://api.fxtwitter.com/status/{id}`, then fetches the parent by ID. |
| Collect media | Parse `img[src]` in RSS descriptions for HTTPS images on `pbs.twimg.com`. Save the URL, alt text, and kind (photo, video thumbnail, or link preview). For JSON posts and embedded quotes, read `media.photos[].url` and `media.videos[].thumbnail_url`. Image previews are cached locally. |
| Refresh a watched account | Check the FxTwitter profile by handle or numeric account ID and use VxTwitter as a fallback. If FxTwitter v2 supplied the previous count, try it first to preserve the comparison baseline. A rate-limited count provider pauses for the rest of that scan. When the count or RSS feed fails, retry the failed lookup once after checking the other accounts. The retry can use the verified handle spelling from the feed. |
| Verify a captured post | Request X's syndication endpoint with the saved ID. A matching ID establishes visibility. An explicit author-deletion notice records the deletion immediately. For an ambiguous response, consult FxTwitter unless X supplied a different tombstone. An X HTTP 404 plus an FxTwitter HTTP 404 with `NOT_FOUND` records one missing observation. |

History stops when the newest dated, non-pinned post by the requested author on a page is older than the start date, the feed omits the next cursor, a cursor repeats, or three consecutive pages contain zero items. The collector waits 350 ms between pages. A feed can end before reaching the requested date. [RSS and JSON parsing](src/lib.rs) · [History pagination](src/native/history.rs) · [Count comparisons](src/native/counts.rs) · [Availability checks](src/native/monitor.rs)

</details>

## Deletion stats and collages

Open **Stats** in the desktop app or expand **Deletion stats** in the browser archive to see accounts ranked by the number of archived posts with an explicit author-deletion notice. Open a collage beside an account to view its saved cards. Archive refreshes generate PNGs in `exports/deletion-collages/`, with up to nine posts per image. A post that becomes visible again drops out of the ranking on refresh.

## Deletion monitoring

Enable **Watch** for a profile in **Accounts**, then choose **Monitor → Start hourly checks**. Keep the app open for scheduled checks. **Check now** runs a single pass. Configure Discord mentions or a Telegram channel under **Alerts** and use **Send test** to verify delivery.

With a fixed collection date, hourly checks and archive audits cover posts from that UTC date onward. In rolling collection mode, every hourly check covers the full saved history of each watched author, including posts captured inside quotes and cached reply parents. **Deleted** includes explicit author-deletion notices and posts that both providers found missing on two checks at least 59 minutes apart. A count decrease can still prompt a six-month history scan when the archive cannot explain it.

Hourly checks also capture up to three recent RSS pages per account from the feed that includes replies. The monitor checks a second page when a cursor is available, even if the first page overlaps the timeline. It stops when a later page adds no in-range IDs, the cursor ends or repeats, or the page limit is reached. Count comparisons still use the ordinary timeline.

To refresh the feeds and record counts for all watched accounts, run `& '.\XA Scrape.exe' --audit-accounts` from the archive folder in PowerShell. Append space-separated handles to check only those profiles. The command saves a dated account report in `monitor-data`.

To recheck all captured authors, run `& '.\XA Scrape.exe' --audit-captures` from the archive folder in PowerShell. The audit updates **Deleted** and writes a dated report to `monitor-data` with every unavailable or inconclusive ID. Alert delivery runs during normal monitoring.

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
if ($LASTEXITCODE -ne 0) { throw "Desktop build failed." }
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/verify_windows_icon.ps1 -Executable target/release/desktop.exe
if ($LASTEXITCODE -ne 0) { throw "Desktop icon verification failed." }
Copy-Item target/release/desktop.exe 'XA Scrape.exe'
```

Screenshots use fictional Orbit Desk posts and NASA imagery. The app icon uses the Simple Icons X mark. [NASA Image and Video Library](https://images.nasa.gov/) · [Simple Icons](https://github.com/simple-icons/simple-icons)

## License

[AGPL-3.0-or-later](LICENSE)

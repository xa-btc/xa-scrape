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
| Scan a profile | Fetch one page from `https://nitter.mizuki.st/{handle}/rss`. Set `XA_X_MIRROR` to override the base URL for this scan and hourly wall refreshes. The parser checks the RSS channel handle, extracts the author and numeric post ID from each item’s status link, and saves the canonical X URL, `pubDate`, `title`, and HTML `description`. |
| Collect history | Start at `https://nitter.mizuki.st/{handle}/rss`, or `/{handle}/with_replies/rss` on the same host when **Include replies** is selected. History uses this fixed host. Read the response’s `min-id` header and send its value as `?cursor=...` on the next GET. Each page adds distinct, in-range post IDs and saves the page URL, cursor used, item count, and next cursor under `scans/capture-timeline/` or `scans/capture-with-replies/`. An interrupted scan can resume with the same start date. |
| Scan a post | Fetch `https://api.fxtwitter.com/{handle}/status/{id}`. Verify the returned `tweet.id` and presence of `tweet.text`, then save the `tweet` object with its attachment list. For a reply, the app uses the saved parent ID or looks up the child’s `replying_to_status` at `https://api.fxtwitter.com/status/{id}`, then fetches the parent by ID. |
| Collect media | Parse `img[src]` in RSS descriptions for HTTPS images on `pbs.twimg.com`. Save the URL, alt text, and kind (photo, video thumbnail, or link preview). For JSON posts and embedded quotes, read `media.photos[].url` and `media.videos[].thumbnail_url`. Image previews are cached locally. |
| Refresh a watched account | Read `user.tweets` from `https://api.fxtwitter.com/{handle}`, falling back to `tweet_count` from `https://api.vxtwitter.com/{handle}`. Fetch the RSS wall using the returned handle capitalization, retrying the configured spelling if different and the request fails. A provider switch starts a new baseline. Repeated or older VxTwitter timestamps cannot trigger a count decrease. |
| Verify a missing post | Request `https://api.fxtwitter.com/status/{id}`. An HTTP 404 with JSON message `NOT_FOUND` triggers a second GET to `https://cdn.syndication.twimg.com/tweet-result?id={id}&token=1`. A second 404 records one missing observation. A successful lookup with the matching ID establishes visibility. Network errors and ambiguous responses are inconclusive. |

History stops when the newest dated, non-pinned post by the requested author on a page is older than the start date, the feed omits the next cursor, a cursor repeats, or three consecutive pages contain zero items. The collector waits 350 ms between pages. A feed can end before reaching the requested date. [RSS and JSON parsing](src/lib.rs) · [History pagination](src/native/history.rs) · [Count comparisons](src/native/counts.rs) · [Availability checks](src/native/monitor.rs)

</details>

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

## License

[AGPL-3.0-or-later](LICENSE)

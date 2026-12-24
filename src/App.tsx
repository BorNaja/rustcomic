import { useState, useEffect, useRef } from "react";

// Terminal mockup data
const terminalScreens = {
  main: {
    title: "Main Menu",
    lines: [
      { text: "┌─────────────────────────────────────────────────────────────┐", color: "text-purple-400" },
      { text: "│  GetComics TUI v0.1.0                                       │", color: "text-purple-400" },
      { text: "├─────────────────────────────────────────────────────────────┤", color: "text-purple-400" },
      { text: "│                                                             │", color: "text-gray-600" },
      { text: "│  ▶ Search Comics                                            │", color: "text-yellow-300" },
      { text: "│    Options                                                  │", color: "text-white" },
      { text: "│    Downloads (3)                                            │", color: "text-white" },
      { text: "│    Quit                                                     │", color: "text-red-400" },
      { text: "│                                                             │", color: "text-gray-600" },
      { text: "└─────────────────────────────────────────────────────────────┘", color: "text-purple-400" },
    ],
  },
  search: {
    title: "Search",
    lines: [
      { text: "┌─ Search (Enter to search, Esc to go back) ──────────────────┐", color: "text-cyan-400" },
      { text: "│ > Batman 2023_                                              │", color: "text-white" },
      { text: "└─────────────────────────────────────────────────────────────┘", color: "text-cyan-400" },
      { text: "┌─ Info ──────────────────────────────────────────────────────┐", color: "text-gray-500" },
      { text: "│  Tips:                                                      │", color: "text-yellow-400" },
      { text: "│  • Type your search query and press Enter                   │", color: "text-gray-300" },
      { text: "│  • Use Esc to go back to the main menu                      │", color: "text-gray-300" },
      { text: "│                                                             │", color: "text-gray-600" },
      { text: "│  Current filters:                                           │", color: "text-cyan-400" },
      { text: "│    Date: 2023                                               │", color: "text-gray-300" },
      { text: "│    Min issue: None                                          │", color: "text-gray-300" },
      { text: "│    Max issue: None                                          │", color: "text-gray-300" },
      { text: "│    Results per page: 15                                     │", color: "text-gray-300" },
      { text: "└─────────────────────────────────────────────────────────────┘", color: "text-gray-500" },
    ],
  },
  results: {
    title: "Results",
    lines: [
      { text: "┌─ Results: Batman (Page 1) - Space:select Enter:download ────┐", color: "text-purple-400" },
      { text: "│ ▶  1  Batman #138 (2024)                    [Direct]        │", color: "text-yellow-300" },
      { text: "│    2  Batman #137 (2024)                    [Direct]        │", color: "text-white" },
      { text: "│ ●  3  Batman: City of Bane TPB              [Mediafire]     │", color: "text-green-400" },
      { text: "│    4  Batman #136 (2023)                    [Direct]        │", color: "text-white" },
      { text: "│    5  Batman vs Robin #5 (2024)             [Direct]        │", color: "text-white" },
      { text: "│    6  Batman: Gotham Knights #12            [Direct]        │", color: "text-white" },
      { text: "│    7  Batman and Robin #8 (2024)            [Direct]        │", color: "text-white" },
      { text: "│    8  Detective Comics #1078                [Direct]        │", color: "text-white" },
      { text: "│    9  Batman: Dark Patterns TPB             [Mediafire]     │", color: "text-white" },
      { text: "│   10  Batman/Superman: World's Finest #22   [Direct]        │", color: "text-white" },
      { text: "└─────────────────────────────────────────────────────────────┘", color: "text-purple-400" },
    ],
  },
  downloads: {
    title: "Downloads",
    lines: [
      { text: "┌─ Downloads (c:cancel d:clear v:view URL Esc:back) ──────────┐", color: "text-cyan-400" },
      { text: "│ ▶ Batman #138 (2024).cbz  [Completed] 100%  45.2MB         │", color: "text-green-400" },
      { text: "│   [MF] Batman: CoB TPB    [Completed] link saved           │", color: "text-yellow-400" },
      { text: "│   Batman #137 (2024).cbz  [Downloading] 67%  30.1/45.0MB   │", color: "text-cyan-400" },
      { text: "│   Batman vs Robin #5.cbz  [Pending]                        │", color: "text-gray-400" },
      { text: "├─────────────────────────────────────────────────────────────┤", color: "text-cyan-400" },
      { text: "│  Total: 4   Active: 1   Done: 2   Failed: 0               │", color: "text-white" },
      { text: "└─────────────────────────────────────────────────────────────┘", color: "text-cyan-400" },
    ],
  },
};

type ScreenKey = keyof typeof terminalScreens;

function TerminalMockup() {
  const [currentScreen, setCurrentScreen] = useState<ScreenKey>("main");
  const [isTyping, setIsTyping] = useState(false);
  const screens: ScreenKey[] = ["main", "search", "results", "downloads"];

  useEffect(() => {
    const interval = setInterval(() => {
      const currentIndex = screens.indexOf(currentScreen);
      const nextIndex = (currentIndex + 1) % screens.length;
      setIsTyping(true);
      setTimeout(() => {
        setCurrentScreen(screens[nextIndex]);
        setIsTyping(false);
      }, 300);
    }, 4000);
    return () => clearInterval(interval);
  }, [currentScreen]);

  const screen = terminalScreens[currentScreen];

  return (
    <div className="w-full max-w-3xl mx-auto">
      {/* Terminal header */}
      <div className="bg-gray-800 rounded-t-lg px-4 py-2 flex items-center gap-2">
        <div className="w-3 h-3 rounded-full bg-red-500"></div>
        <div className="w-3 h-3 rounded-full bg-yellow-500"></div>
        <div className="w-3 h-3 rounded-full bg-green-500"></div>
        <span className="ml-4 text-gray-400 text-sm font-mono">
          getcomics-tui — {screen.title}
        </span>
      </div>
      {/* Terminal body */}
      <div className="bg-gray-900 rounded-b-lg p-4 font-mono text-sm overflow-x-auto">
        <div className={`transition-opacity duration-300 ${isTyping ? "opacity-50" : "opacity-100"}`}>
          {screen.lines.map((line, i) => (
            <div key={`${currentScreen}-${i}`} className={`${line.color} whitespace-pre leading-relaxed`}>
              {line.text}
            </div>
          ))}
        </div>
        {/* Screen tabs */}
        <div className="mt-4 flex gap-2">
          {screens.map((s) => (
            <button
              key={s}
              onClick={() => setCurrentScreen(s)}
              className={`px-3 py-1 rounded text-xs font-mono transition-all ${
                currentScreen === s
                  ? "bg-purple-600 text-white"
                  : "bg-gray-700 text-gray-400 hover:bg-gray-600"
              }`}
            >
              {s}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

function FileTree() {
  const files = [
    { name: "Cargo.toml", desc: "Project manifest & dependencies", icon: "📦" },
    { name: "src/", desc: "", icon: "📁", isDir: true },
    { name: "  main.rs", desc: "Entry point, CLI args (clap), terminal setup", icon: "🦀" },
    { name: "  app.rs", desc: "Application state, event handling, screen routing", icon: "🦀" },
    { name: "  scraper.rs", desc: "Web scraping getcomics.org (reqwest + scraper)", icon: "🦀" },
    { name: "  download.rs", desc: "Download management with progress tracking", icon: "🦀" },
    { name: "  ui.rs", desc: "TUI rendering with ratatui", icon: "🦀" },
    { name: "  events.rs", desc: "Event handling module", icon: "🦀" },
  ];

  return (
    <div className="bg-gray-900 rounded-lg p-6 font-mono text-sm">
      {files.map((file, i) => (
        <div key={i} className={`flex items-center gap-3 py-1 ${file.isDir ? "mt-2" : ""}`}>
          <span className="text-lg">{file.icon}</span>
          <span className={`${file.isDir ? "text-yellow-400 font-bold" : "text-blue-300"}`}>
            {file.name}
          </span>
          {file.desc && (
            <span className="text-gray-500 text-xs ml-2">— {file.desc}</span>
          )}
        </div>
      ))}
    </div>
  );
}

function CodeBlock({ title, code, language = "rust" }: { title: string; code: string; language?: string }) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    navigator.clipboard.writeText(code);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  };

  return (
    <div className="bg-gray-900 rounded-lg overflow-hidden">
      <div className="flex items-center justify-between px-4 py-2 bg-gray-800 border-b border-gray-700">
        <span className="text-gray-300 text-sm font-mono">{title}</span>
        <button
          onClick={handleCopy}
          className="text-gray-400 hover:text-white text-xs px-2 py-1 rounded bg-gray-700 hover:bg-gray-600 transition-colors"
        >
          {copied ? "✓ Copied" : "Copy"}
        </button>
      </div>
      <pre className="p-4 overflow-x-auto text-sm">
        <code className="text-gray-300 font-mono whitespace-pre">{code}</code>
      </pre>
    </div>
  );
}

function ComparisonTable() {
  const features = [
    { feature: "Language", python: "Python 3", rust: "Rust" },
    { feature: "TUI Framework", python: "rich (library)", rust: "ratatui (native TUI)" },
    { feature: "HTTP Client", python: "requests", rust: "reqwest (async)" },
    { feature: "HTML Parsing", python: "BeautifulSoup", rust: "scraper" },
    { feature: "CLI Parsing", python: "argparse", rust: "clap (derive)" },
    { feature: "Concurrency", python: "Synchronous", rust: "tokio (async)" },
    { feature: "Binary Size", python: "~10MB + deps", rust: "~3MB single binary" },
    { feature: "Startup Time", python: "~200ms", rust: "~5ms" },
    { feature: "Memory Usage", python: "~30MB", rust: "~5MB" },
    { feature: "Distribution", python: "pip install + Python", rust: "Single binary, no deps" },
    { feature: "Error Handling", python: "Exceptions", rust: "Result<T, E> + anyhow" },
    { feature: "Type Safety", python: "Dynamic", rust: "Static (compile-time)" },
  ];

  return (
    <div className="overflow-x-auto">
      <table className="w-full text-sm">
        <thead>
          <tr className="border-b border-gray-700">
            <th className="text-left py-3 px-4 text-gray-400">Feature</th>
            <th className="text-left py-3 px-4 text-blue-400">Python (Original)</th>
            <th className="text-left py-3 px-4 text-orange-400">Rust (Rewrite)</th>
          </tr>
        </thead>
        <tbody>
          {features.map((row, i) => (
            <tr key={i} className="border-b border-gray-800 hover:bg-gray-800/50">
              <td className="py-2 px-4 text-gray-300 font-medium">{row.feature}</td>
              <td className="py-2 px-4 text-gray-400">{row.python}</td>
              <td className="py-2 px-4 text-green-400">{row.rust}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function ArchitectureDiagram() {
  return (
    <div className="bg-gray-900 rounded-lg p-6">
      <div className="flex flex-col items-center gap-4">
        {/* Top layer */}
        <div className="flex gap-4 flex-wrap justify-center">
          <div className="bg-purple-900/50 border border-purple-500 rounded-lg px-4 py-3 text-center">
            <div className="text-purple-300 font-bold text-sm">main.rs</div>
            <div className="text-gray-400 text-xs">CLI + Terminal Setup</div>
          </div>
        </div>
        {/* Arrow */}
        <div className="text-gray-500">↓</div>
        {/* Middle layer */}
        <div className="flex gap-4 flex-wrap justify-center">
          <div className="bg-cyan-900/50 border border-cyan-500 rounded-lg px-4 py-3 text-center">
            <div className="text-cyan-300 font-bold text-sm">app.rs</div>
            <div className="text-gray-400 text-xs">State + Events</div>
          </div>
          <div className="bg-green-900/50 border border-green-500 rounded-lg px-4 py-3 text-center">
            <div className="text-green-300 font-bold text-sm">ui.rs</div>
            <div className="text-gray-400 text-xs">Rendering</div>
          </div>
        </div>
        {/* Arrow */}
        <div className="text-gray-500">↓</div>
        {/* Bottom layer */}
        <div className="flex gap-4 flex-wrap justify-center">
          <div className="bg-yellow-900/50 border border-yellow-500 rounded-lg px-4 py-3 text-center">
            <div className="text-yellow-300 font-bold text-sm">scraper.rs</div>
            <div className="text-gray-400 text-xs">getcomics.org</div>
          </div>
          <div className="bg-red-900/50 border border-red-500 rounded-lg px-4 py-3 text-center">
            <div className="text-red-300 font-bold text-sm">download.rs</div>
            <div className="text-gray-400 text-xs">File Downloads</div>
          </div>
        </div>
        {/* Arrow */}
        <div className="text-gray-500">↓</div>
        {/* External */}
        <div className="flex gap-4 flex-wrap justify-center">
          <div className="bg-gray-800 border border-gray-600 rounded-lg px-4 py-3 text-center">
            <div className="text-gray-300 font-bold text-sm">getcomics.org</div>
            <div className="text-gray-500 text-xs">Web Source</div>
          </div>
          <div className="bg-gray-800 border border-gray-600 rounded-lg px-4 py-3 text-center">
            <div className="text-gray-300 font-bold text-sm">Local Disk</div>
            <div className="text-gray-500 text-xs">~/Downloads/Comics</div>
          </div>
        </div>
      </div>
    </div>
  );
}

export default function App() {
  const [activeTab, setActiveTab] = useState<"overview" | "code" | "architecture">("overview");

  return (
    <div className="min-h-screen bg-gray-950 text-white">
      {/* Hero */}
      <header className="relative overflow-hidden">
        <div className="absolute inset-0 bg-gradient-to-br from-purple-900/20 via-transparent to-cyan-900/20"></div>
        <div className="relative max-w-6xl mx-auto px-6 py-16">
          <div className="flex items-center gap-3 mb-4">
            <span className="text-4xl">🦀</span>
            <h1 className="text-4xl md:text-5xl font-bold bg-gradient-to-r from-purple-400 to-cyan-400 bg-clip-text text-transparent">
              getcomics-tui
            </h1>
          </div>
          <p className="text-xl text-gray-400 mb-2">
            A blazingly fast TUI for searching & downloading comics from getcomics.org
          </p>
          <p className="text-gray-500 mb-8">
            Rewritten from Python → Rust with <code className="text-orange-400">ratatui</code>,{" "}
            <code className="text-blue-400">reqwest</code>, and <code className="text-green-400">tokio</code>
          </p>

          {/* Badges */}
          <div className="flex flex-wrap gap-2 mb-8">
            {["Rust", "ratatui", "tokio", "reqwest", "scraper", "clap", "async", "TUI"].map((tag) => (
              <span
                key={tag}
                className="px-3 py-1 rounded-full text-xs font-medium bg-gray-800 text-gray-300 border border-gray-700"
              >
                {tag}
              </span>
            ))}
          </div>

          {/* Terminal Mockup */}
          <TerminalMockup />
        </div>
      </header>

      {/* Content */}
      <main className="max-w-6xl mx-auto px-6 pb-16">
        {/* Tabs */}
        <div className="flex gap-1 mb-8 bg-gray-900 rounded-lg p-1 w-fit">
          {(["overview", "code", "architecture"] as const).map((tab) => (
            <button
              key={tab}
              onClick={() => setActiveTab(tab)}
              className={`px-4 py-2 rounded-md text-sm font-medium transition-all ${
                activeTab === tab
                  ? "bg-purple-600 text-white"
                  : "text-gray-400 hover:text-white hover:bg-gray-800"
              }`}
            >
              {tab.charAt(0).toUpperCase() + tab.slice(1)}
            </button>
          ))}
        </div>

        {activeTab === "overview" && (
          <div className="space-y-12">
            {/* Features */}
            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">✨ Features</h2>
              <div className="grid md:grid-cols-2 gap-4">
                {[
                  { icon: "🔍", title: "Interactive Search", desc: "Full-text search with real-time filtering and pagination" },
                  { icon: "📥", title: "Download Manager", desc: "Track downloads with progress bars, pause/resume support" },
                  { icon: "⚡", title: "Async Downloads", desc: "Powered by tokio for non-blocking concurrent operations" },
                  { icon: "🎨", title: "Beautiful TUI", desc: "Built with ratatui for smooth, responsive terminal rendering" },
                  { icon: "🔗", title: "Multi-Source", desc: "Handles direct downloads and Mediafire links automatically" },
                  { icon: "⚙️", title: "Configurable", desc: "Filter by date, issue range, results count, and more" },
                  { icon: "📦", title: "Single Binary", desc: "No runtime dependencies — just one compiled executable" },
                  { icon: "🚀", title: "Blazingly Fast", desc: "~5ms startup, ~5MB memory, native performance" },
                ].map((feature, i) => (
                  <div
                    key={i}
                    className="bg-gray-900 border border-gray-800 rounded-lg p-4 hover:border-purple-500/50 transition-colors"
                  >
                    <div className="flex items-center gap-3 mb-2">
                      <span className="text-2xl">{feature.icon}</span>
                      <h3 className="font-bold text-white">{feature.title}</h3>
                    </div>
                    <p className="text-gray-400 text-sm">{feature.desc}</p>
                  </div>
                ))}
              </div>
            </section>

            {/* Comparison */}
            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">📊 Python vs Rust Comparison</h2>
              <div className="bg-gray-900 rounded-lg border border-gray-800 overflow-hidden">
                <ComparisonTable />
              </div>
            </section>

            {/* Installation */}
            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">📦 Installation</h2>
              <CodeBlock
                title="Build from source"
                code={`# Clone the repository
git clone https://github.com/yourusername/getcomics-tui.git
cd getcomics-tui

# Build in release mode
cargo build --release

# Run
./target/release/getcomics-tui

# Or with arguments
./target/release/getcomics-tui --query "batman" --date 2023`}
              />
              <div className="mt-4">
                <CodeBlock
                  title="Install with cargo"
                  code={`cargo install getcomics-tui`}
                />
              </div>
            </section>
          </div>
        )}

        {activeTab === "code" && (
          <div className="space-y-8">
            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">📂 Project Structure</h2>
              <FileTree />
            </section>

            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">🦀 Key Code Snippets</h2>

              <div className="space-y-6">
                <div>
                  <h3 className="text-lg font-semibold text-orange-400 mb-3">CLI Arguments (main.rs)</h3>
                  <CodeBlock
                    title="src/main.rs"
                    code={`/// A TUI-based CLI tool to search for and download comics
#[derive(Parser, Debug, Clone)]
#[command(name = "getcomics-tui", version, about)]
pub struct Args {
    /// Search query for comics
    #[arg(short, long)]
    pub query: Option<String>,

    /// Filter comics newer than this year (YYYY)
    #[arg(short = 'd', long)]
    pub date: Option<u32>,

    /// Download directory
    #[arg(short, long, default_value = "~/Downloads/Comics")]
    pub output: String,

    /// Minimum issue number filter
    #[arg(long)]
    pub min: Option<u32>,

    /// Maximum issue number filter
    #[arg(long)]
    pub max: Option<u32>,

    /// Number of results to show per page
    #[arg(short, long, default_value_t = 15)]
    pub results: u32,

    /// Use aria2c for downloads
    #[arg(short, long)]
    pub aria2c: bool,
}`}
                  />
                </div>

                <div>
                  <h3 className="text-lg font-semibold text-orange-400 mb-3">Web Scraper (scraper.rs)</h3>
                  <CodeBlock
                    title="src/scraper.rs"
                    code={`/// Search getcomics.org and return comic results
pub async fn search_comics(query: &str, page: u32, num_results: u32) 
    -> Result<Vec<ComicResult>> 
{
    let client = Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(15))
        .build()?;

    // Step 1: Find article pages from search results
    let search_url = format!(
        "{}/page/{}?s={}", 
        BASE_URL, page, encode(query)
    );
    let page_links = find_article_pages(&client, &search_url).await?;

    // Step 2: Get download links from each page
    let mut results = Vec::new();
    for (url, title) in page_links.iter().take(num_results as usize) {
        match get_download_link(&client, url).await {
            Ok((download_url, source_type)) => {
                results.push(ComicResult {
                    title: title.clone(),
                    page_url: url.clone(),
                    download_url,
                    source_type,
                });
            }
            Err(_) => continue,
        }
    }
    Ok(results)
}`}
                  />
                </div>

                <div>
                  <h3 className="text-lg font-semibold text-orange-400 mb-3">TUI Rendering (ui.rs)</h3>
                  <CodeBlock
                    title="src/ui.rs"
                    code={`pub fn draw(f: &mut Frame, app: &App) {
    let size = f.area();

    // Main layout: header + content + footer
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),  // Header with tabs
            Constraint::Min(0),    // Content area
            Constraint::Length(3), // Footer/status bar
        ])
        .split(size);

    draw_header(f, app, chunks[0]);
    draw_content(f, app, chunks[1]);
    draw_footer(f, app, chunks[2]);

    // Overlay popups if active
    if app.show_help {
        draw_help_overlay(f, size);
    }
}`}
                  />
                </div>

                <div>
                  <h3 className="text-lg font-semibold text-orange-400 mb-3">Dependencies (Cargo.toml)</h3>
                  <CodeBlock
                    title="Cargo.toml"
                    code={`[dependencies]
# TUI framework
ratatui = "0.28"
crossterm = "0.28"

# Async runtime
tokio = { version = "1", features = ["full"] }

# HTTP client
reqwest = { version = "0.12", features = ["stream"] }

# HTML parsing (like BeautifulSoup)
scraper = "0.21"

# CLI argument parsing
clap = { version = "4", features = ["derive"] }

# Error handling
anyhow = "1"
thiserror = "1"

# Utilities
urlencoding = "2"
dirs = "5"
regex = "1"
chrono = "0.4"
serde = { version = "1", features = ["derive"] }
serde_json = "1"`}
                  />
                </div>
              </div>
            </section>
          </div>
        )}

        {activeTab === "architecture" && (
          <div className="space-y-12">
            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">🏗️ Architecture</h2>
              <ArchitectureDiagram />
            </section>

            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">🔄 Data Flow</h2>
              <div className="bg-gray-900 rounded-lg p-6 space-y-4">
                {[
                  {
                    step: "1",
                    title: "User Input",
                    desc: "User types search query in the TUI search screen",
                    color: "border-purple-500 bg-purple-900/20",
                  },
                  {
                    step: "2",
                    title: "App State Update",
                    desc: "app.rs handles the key event, updates search state, triggers search",
                    color: "border-cyan-500 bg-cyan-900/20",
                  },
                  {
                    step: "3",
                    title: "Async Scraping",
                    desc: "scraper.rs uses reqwest to fetch getcomics.org, parses HTML with scraper crate",
                    color: "border-yellow-500 bg-yellow-900/20",
                  },
                  {
                    step: "4",
                    title: "Results Display",
                    desc: "ui.rs renders the results list with ratatui, showing titles and source types",
                    color: "border-green-500 bg-green-900/20",
                  },
                  {
                    step: "5",
                    title: "Download",
                    desc: "download.rs fetches files with progress tracking, saves to disk",
                    color: "border-red-500 bg-red-900/20",
                  },
                ].map((item) => (
                  <div key={item.step} className={`border-l-4 ${item.color} rounded-r-lg p-4`}>
                    <div className="flex items-center gap-3">
                      <span className="w-8 h-8 rounded-full bg-gray-800 flex items-center justify-center text-sm font-bold text-white">
                        {item.step}
                      </span>
                      <h3 className="font-bold text-white">{item.title}</h3>
                    </div>
                    <p className="text-gray-400 text-sm mt-1 ml-11">{item.desc}</p>
                  </div>
                ))}
              </div>
            </section>

            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">🎯 Design Decisions</h2>
              <div className="grid md:grid-cols-2 gap-4">
                {[
                  {
                    title: "ratatui over cursive",
                    desc: "ratatui provides a more flexible, immediate-mode rendering model that's better for complex layouts and animations.",
                  },
                  {
                    title: "reqwest over ureq",
                    desc: "Async HTTP with connection pooling gives better performance when fetching multiple pages concurrently.",
                  },
                  {
                    title: "scraper over kiesel",
                    desc: "scraper provides CSS selector-based parsing similar to BeautifulSoup, making the port straightforward.",
                  },
                  {
                    title: "anyhow + thiserror",
                    desc: "anyhow for application-level error handling, thiserror for library-level typed errors. Best of both worlds.",
                  },
                  {
                    title: "clap derive",
                    desc: "Declarative CLI argument parsing with automatic help text generation and validation.",
                  },
                  {
                    title: "tokio runtime",
                    desc: "Full async runtime enabling concurrent downloads and non-blocking I/O for responsive TUI.",
                  },
                ].map((item, i) => (
                  <div key={i} className="bg-gray-900 border border-gray-800 rounded-lg p-4">
                    <h3 className="font-bold text-orange-400 mb-2">{item.title}</h3>
                    <p className="text-gray-400 text-sm">{item.desc}</p>
                  </div>
                ))}
              </div>
            </section>

            <section>
              <h2 className="text-2xl font-bold mb-6 text-white">🗺️ Keyboard Navigation</h2>
              <div className="bg-gray-900 rounded-lg p-6">
                <div className="grid md:grid-cols-2 gap-6">
                  <div>
                    <h3 className="text-sm font-bold text-purple-400 mb-3 uppercase tracking-wider">Global</h3>
                    <div className="space-y-2">
                      {[
                        ["Ctrl+C", "Quit"],
                        ["?", "Toggle help"],
                        ["↑/k", "Move up"],
                        ["↓/j", "Move down"],
                        ["Enter", "Confirm/Select"],
                        ["Esc", "Go back"],
                      ].map(([key, action]) => (
                        <div key={key} className="flex items-center gap-3">
                          <kbd className="px-2 py-1 bg-gray-800 rounded text-xs text-gray-300 border border-gray-700 font-mono">
                            {key}
                          </kbd>
                          <span className="text-gray-400 text-sm">{action}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                  <div>
                    <h3 className="text-sm font-bold text-cyan-400 mb-3 uppercase tracking-wider">Results Screen</h3>
                    <div className="space-y-2">
                      {[
                        ["Space", "Toggle selection"],
                        ["a", "Select all"],
                        ["n", "Next page"],
                        ["p", "Previous page"],
                        ["Enter", "Download selected"],
                      ].map(([key, action]) => (
                        <div key={key} className="flex items-center gap-3">
                          <kbd className="px-2 py-1 bg-gray-800 rounded text-xs text-gray-300 border border-gray-700 font-mono">
                            {key}
                          </kbd>
                          <span className="text-gray-400 text-sm">{action}</span>
                        </div>
                      ))}
                    </div>
                  </div>
                </div>
              </div>
            </section>
          </div>
        )}
      </main>

      {/* Footer */}
      <footer className="border-t border-gray-800 py-8">
        <div className="max-w-6xl mx-auto px-6 text-center">
          <p className="text-gray-500 text-sm">
            🦀 Rewritten in Rust • Original by{" "}
            <a href="https://github.com/UlucKaymak/getcomics-downloader" className="text-purple-400 hover:underline">
              UlucKaymak
            </a>{" "}
            • Built with ratatui + tokio + reqwest
          </p>
        </div>
      </footer>
    </div>
  );
}

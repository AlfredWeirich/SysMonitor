**Steps to create an MacOs App**


1. cargo install cargo-bundle

0. Create or Load a png-Icon

2. Add bundle metadata to your Cargo.toml:
[package.metadata.bundle]
name = "SysMonitor"
identifier = "eu.aweirich.sysmonitor"
icon = ["assets/AppIcon.icns"]       
#resources = ["assets/"]        


3. Make an .icns from your PNG(s)
Create an iconset with the required sizes, then convert:
mkdir MyApp.iconset
sips -z 16 16     icon.png --out MyApp.iconset/icon_16x16.png
sips -z 32 32     icon.png --out MyApp.iconset/icon_16x16@2x.png
sips -z 32 32     icon.png --out MyApp.iconset/icon_32x32.png
sips -z 64 64     icon.png --out MyApp.iconset/icon_32x32@2x.png
sips -z 128 128   icon.png --out MyApp.iconset/icon_128x128.png
sips -z 256 256   icon.png --out MyApp.iconset/icon_128x128@2x.png
sips -z 256 256   icon.png --out MyApp.iconset/icon_256x256.png
sips -z 512 512   icon.png --out MyApp.iconset/icon_256x256@2x.png
sips -z 512 512   icon.png --out MyApp.iconset/icon_512x512.png
cp icon.png MyApp.iconset/icon_512x512@2x.png   # needs a 1024x1024 source
iconutil -c icns MyApp.iconset -o AppIcon.icns

4. Put MyApp.iconset to assets directory

5. cargo bundle --release

6. Test the app
open target/release/bundle/osx/SysMonitor.app

7. Quick ways to edit/check the plist
/usr/libexec/PlistBuddy -c "Print" target/release/bundle/osx/SysMonitor.app/Contents/Info.plist

**Note: Info.plist is sometimes compressed (binary format)**
macOS often saves `.plist` files in a binary format (`bplist00`) to save space and speed up app launches.
While Apple tools (`PlistBuddy`, Xcode) can read and write both formats automatically, the binary format looks like "garbage" in a normal text editor.

You can easily read it in the terminal with `plutil`:
```bash
plutil -p target/release/bundle/osx/SysMonitor.app/Contents/Info.plist
```

Or you can convert it permanently to readable XML (e.g., to view it in VS Code):
```bash
plutil -convert xml1 target/release/bundle/osx/SysMonitor.app/Contents/Info.plist
```
*(You can also add this `plutil -convert xml1` command to your build script right before `codesign` to always keep it readable).*

8. Check that the .icns is inside the bundle
ls -l target/release/bundle/osx/SysMonitor.app/Contents/Resources

9. Verify Info.plist points to the icon
/usr/libexec/PlistBuddy -c "Print :CFBundleIconFile" target/release/bundle/osx/SysMonitor.app/Contents/Info.plist
If it prints AppIcon.icns, good.

10. Validate the .icns itself (most common cause)
mkdir -p tmp/SM.iconset
iconutil -c iconset "$APP/Contents/Resources/AppIcon.icns" -o tmp/SM.iconset
ls -1 tmp/SM.iconset



6. Put the executable from target/release/bundle/osx/SysMonitor.app into eg ~/Applications or /Applications/
cp -R target/release/bundle/osx/SysMonitor.app /Applications/
or keep it local
cp -R target/release/bundle/osx/SysMonitor.app ~/Applications/
Now it appears in Launchpad, Spotlight search, and you can pin it to the Dock.


- If you plan to distribute it to others, you’ll want to code-sign and notarize
 it, but for your own system, right-click → Open is fine.


** if you use resources = ["assets/"]  **
resources = ["assets/"] tells cargo-bundle to copy whatever you list there into the Resources folder of your .app bundle (i.e. SysMonitor.app/Contents/Resources/…). You can list files, whole folders, or globs. Typical things to put there:

images, icons, cursors
fonts (e.g. custom Iced fonts)
shaders, CSV/JSON, templates, localization files
a default config (read-only)
LICENSE/README, etc.

cargo-bundle preserves the paths, so assets/foo.png becomes Contents/Resources/assets/foo.png. You can include multiple entries and globs, e.g.:
[package.metadata.bundle]
resources = ["assets", "images/**/*.png", "data/config_defaults.json"]

How to load those files at runtime (Rust)
When running from the bundle, your files are under …/Contents/Resources. When running with cargo run, they’re in your project directory. A small helper makes this transparent:

use std::{env, path::{Path, PathBuf}};
fn resource_path(rel: impl AsRef<Path>) -> PathBuf {
    // Path to the running executable
    let exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    // If we’re inside My.app/Contents/MacOS, hop to Contents/Resources
    if let Some(macos_dir) = exe.parent() {
        if macos_dir.ends_with("MacOS") {
            if let Some(contents_dir) = macos_dir.parent() {
                let res = contents_dir.join("Resources");
                return res.join(rel.as_ref());
            }
        }
    }
    // Fallback for `cargo run`: use repo-relative path
    PathBuf::from(rel.as_ref())
}

// Usage:
let icon_path = resource_path("assets/AppIcon.icns");
let out=format!("IconPath: {:?}", icon_path);
let _ =std::fs::write("/Users/fredi/Data/Projekte/Rust/250901_iced_sys_monitor/output.txt", out);



as app with open $APP 
IconPath: "/Users/fredi/Data/Projekte/Rust/250901_iced_sys_monitor/target/release/bundle/osx/SysMonitor.app/Contents/Resources/assets/AppIcon.icns"
as binary with cargo run  --release
IconPath: "assets/AppIcon.icns"

Read-only vs. writable data

Put read-only assets in resources.

For user-writable files (logs, settings), don’t write into the .app. Use a per-user directory like `~/Library/Application Support/SysMonitor/` (via the `directories` crate).

** Running Apps Transferred via Mail / Downloaded from the Internet **
If you send the `.app` bundle to yourself via email (or download it), macOS will apply a **Quarantine** flag to it (`com.apple.quarantine`). Additionally, the executable permissions inside the bundle might get stripped or macOS will force it into a strict sandbox that prevents execution.

To fix this and run the app locally (e.g., from `/tmp` or `~/Downloads`), you must manually remove the quarantine flag and ensure the binary is executable:

```bash
# Remove the quarantine attribute
xattr -d com.apple.quarantine /path/to/target/folder/SysMonitor.app

# Ensure the main executable has execution rights
chmod +x /path/to/target/folder/SysMonitor.app/Contents/MacOS/monitor
```
Only after running these commands will macOS allow the application to launch successfully without crashing or blocking it.

**Zur Erklärung, was da genau passiert:**

*   **Quarantäne (`com.apple.quarantine`):** Wenn eine Datei über das Internet (Browser, Mail, AirDrop) auf einen Mac geladen wird, markiert macOS diese Datei mit einem speziellen "Quarantäne"-Attribut. Wenn man versucht, das App-Bundle zu starten, greift das System ein. Da die App meistens noch nicht von Apple für die Verbreitung notarisiert wurde (wie von einem Entwickler-Account aus), verweigert Gatekeeper den Start oder zwingt die App in eine isolierte Sandbox, aus der sie sofort abstürzt, weil ihr die verlangten Berechtigungen fehlen. Durch `xattr -d com.apple.quarantine ...` heben wir diese Markierung auf.
*   **Ausführungsrechte (`chmod +x`):** App-Bundles sind eigentlich nur normale Ordner. Beim Komprimieren (z. B. beim Zippen für eine E-Mail) oder dem Herunterladen gehen oft die Datei-Metadaten verloren – insbesondere das Flag, das macOS sagt, dass die darin enthaltene Datei `monitor` ein auszuführendes Programm ist und nicht etwa ein Textdokument. Ohne dieses Recht (`+x` für "eXecutable") weigert sich das Betriebssystem schlichtweg, die Befehle darin an den Prozessor weiterzugeben.

** if you want code sign and notarize it: thats an own chapter **
Be in the Apple Developer Program!
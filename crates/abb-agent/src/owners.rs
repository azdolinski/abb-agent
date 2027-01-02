//! Best-effort local diagnostics for status -v. Never open a process's files
//! for reading or include their names in daemon logs or server reports.
use crate::{disk, ui};
use btrfs_image::capture::OrphanUsage;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Default)]
struct Holders {
    name: String,
    processes: BTreeMap<u32, String>,
}

type Files = HashMap<(u64, u64), Holders>; // st_dev, st_ino

fn label(text: &str) -> String {
    text.chars().take(64).flat_map(char::escape_debug).collect()
}

fn inspect(dir: &Path, pid: u32, files: &mut Files) {
    let mut record = |link: &Path| {
        let Ok(path) = fs::read_link(link) else { return };
        let Some(name) = path.file_name() else { return };
        let text = name.to_string_lossy();
        let Some(name) = text.strip_suffix(" (deleted)") else { return };
        let Ok(meta) = fs::metadata(link) else { return };
        if !meta.is_file() || meta.nlink() != 0 {
            return;
        }
        let Some(file) = files.get_mut(&(meta.dev(), meta.ino())) else { return };
        file.name = label(name);
        file.processes.entry(pid).or_insert_with(|| {
            fs::read_to_string(dir.join("comm")).map(|s| label(s.trim_end())).unwrap_or_else(|_| "?".into())
        });
    };
    record(&dir.join("exe"));
    if let Ok(entries) = fs::read_dir(dir.join("fd")) {
        for entry in entries.flatten() {
            record(&entry.path());
        }
    }
    // A mapping can outlive its descriptor. maps may give the Btrfs superblock's
    // device number, so stat the map_files link for the subvolume's actual st_dev.
    let Ok(maps) = fs::File::open(dir.join("maps")) else { return };
    let mut reader = BufReader::new(maps);
    let mut line = Vec::new();
    while let Ok(1..) = reader.read_until(b'\n', &mut line) {
        if line.ends_with(b" (deleted)\n")
            && let Some(end) = line.iter().position(|&b| b == b' ')
            && let Ok(range) = std::str::from_utf8(&line[..end])
        {
            record(&dir.join("map_files").join(range));
        }
        line.clear();
    }
}

pub fn rows(p: &disk::Partition, usage: &OrphanUsage) -> Vec<String> {
    if usage.top.is_empty() {
        return Vec::new();
    }
    // Inode numbers can repeat between subvolumes. Only match known mounts.
    let mut devices = HashMap::new();
    for m in disk::mounts().unwrap_or_default() {
        if p.mounts.contains(&m.target)
            && let Some(id) = m.super_options.split(',').find_map(|s| s.strip_prefix("subvolid=")?.parse::<u64>().ok())
            && let Ok(meta) = fs::metadata(&m.target)
        {
            devices.insert(id, meta.dev());
        }
    }
    let mut files = Files::new();
    for &(id, ino, _) in &usage.top {
        if let Some(&dev) = devices.get(&id) {
            files.entry((dev, ino)).or_default();
        }
    }
    if !files.is_empty() && let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if let Ok(pid) = entry.file_name().to_string_lossy().parse() {
                inspect(&entry.path(), pid, &mut files);
            }
        }
    }
    usage.top.iter().map(|&(id, ino, bytes)| {
        let size = ui::size(bytes);
        if let Some(file) = devices.get(&id).and_then(|&dev| files.get(&(dev, ino)))
            && !file.processes.is_empty()
        {
            let holders = file.processes.iter().map(|(pid, comm)| format!("{comm} ({pid})")).collect::<Vec<_>>();
            format!("{size:>10}  {} · {}", file.name, holders.join(", "))
        } else {
            format!("{size:>10}  subvolume {id} inode {ino} · process unavailable")
        }
    }).collect()
}

#[test]
fn deleted_file_held_twice_is_listed_once() {
    use std::fs::File;
    let pid = std::process::id();
    let path = std::env::temp_dir().join(format!("abb-owner-{pid}\n.test"));
    let file = File::create_new(&path).unwrap();
    let _dup = file.try_clone().unwrap();
    let meta = file.metadata().unwrap();
    fs::remove_file(path).unwrap();
    let key = (meta.dev(), meta.ino());
    let other = (meta.dev() + 1, meta.ino());
    let mut files = Files::from([(key, Holders::default()), (other, Holders::default())]);
    inspect(Path::new("/proc/self"), pid, &mut files);
    assert_eq!(files[&key].name, format!("abb-owner-{pid}\\n.test"));
    assert_eq!(files[&key].processes.len(), 1);
    assert!(files[&key].processes.contains_key(&pid));
    assert!(files[&other].processes.is_empty());
}

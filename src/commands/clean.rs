use crate::cache::TaskCache;
use crate::config::Config;
use crate::logs;
use std::fs;
use std::io;
use std::path::Path;

pub fn execute(target: String, dir: &str, config: &Config) -> io::Result<()> {
    let root = Path::new(dir);
    let mut cleaned_any = false;

    if target == "tree" || target == "*" {
        let targets = vec![
            config.tree.default_output.clone(),
            "struct.txt".to_string(),
            "tree.txt".to_string(),
        ];
        for t in targets {
            if t.is_empty() {
                continue;
            }
            let path = root.join(&t);
            if path.exists() {
                fs::remove_file(&path)?;
                println!("Cleaned: Removed '{}'", path.display());
                cleaned_any = true;
            }
        }
    }

    if target == "all" || target == "*" {
        let targets = vec![
            config.all.default_output.clone(),
            "merged_code.txt".to_string(),
        ];
        for t in targets {
            if t.is_empty() {
                continue;
            }
            let path = root.join(&t);
            if path.exists() {
                fs::remove_file(&path)?;
                println!("Cleaned: Removed '{}'", path.display());
                cleaned_any = true;
            }
        }
    }

    if target == "cache" || target == "*" {
        match TaskCache::clear(root) {
            Ok(true) => {
                println!("Cleaned: Removed '.nexenal/cache.json'");
                cleaned_any = true;
            }
            Ok(false) => {}
            Err(e) => {
                return Err(io::Error::other(e));
            }
        }
    }

    if (target == "logs" || target == "*") && logs::clear(root).map_err(io::Error::other)? {
        println!("Cleaned: Removed '.nexenal/logs'");
        cleaned_any = true;
    }

    if !cleaned_any {
        println!("Nothing to clean for target '{}'.", target);
    } else {
        println!("Success! Cleanup completed.");
    }

    Ok(())
}

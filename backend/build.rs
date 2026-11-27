use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=../frontend/dist");
    println!("cargo:rerun-if-changed=assets/index.html");
    let output = env::var_os("OUT_DIR").unwrap();
    let root = Path::new("../frontend/dist");
    let mut files = vec![];
    if root.join("index.html").is_file() {
        collect(root, root, &mut files);
    } else {
        files.push((
            "index.html".to_string(),
            Path::new("assets/index.html").canonicalize().unwrap(),
        ));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut source = String::from("static WEB_ASSETS: &[(&str, &[u8])] = &[\n");
    for (name, path) in files {
        let snapshot = Path::new(&output).join("web").join(&name);
        fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        fs::copy(path, &snapshot).unwrap();
        source.push_str(&format!(
            "({name:?}, include_bytes!({:?})),\n",
            snapshot.to_string_lossy()
        ));
    }
    source.push_str("];\n");
    fs::write(Path::new(&output).join("web_assets.rs"), source).unwrap();
}

fn collect(root: &Path, directory: &Path, files: &mut Vec<(String, std::path::PathBuf)>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(root, &path, files);
        } else {
            files.push((
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                path.canonicalize().unwrap(),
            ));
        }
    }
}

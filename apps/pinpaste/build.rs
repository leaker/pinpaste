fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=pinpaste.rc");
        println!("cargo:rerun-if-changed=../../assets/icons/pinpaste.ico");
        println!("cargo:rerun-if-changed=../../assets/platform/windows/pinpaste.manifest");
        embed_resource::compile("pinpaste.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Windows application resources");
    }
}

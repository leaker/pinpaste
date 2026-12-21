fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=pinpaste.rc");
        println!("cargo:rerun-if-changed=../../assets/icons/pinpaste.ico");
        // GPUI links the process manifest. This crate supplies only the icon and version.
        embed_resource::compile("pinpaste.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Windows application resources");
    }
}

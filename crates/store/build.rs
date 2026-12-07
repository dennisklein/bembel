// The binary embeds the migrations: rebuild when one changes.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}

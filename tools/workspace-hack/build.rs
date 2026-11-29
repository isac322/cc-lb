// Reference every direct `[build-dependencies]` entry so Cargo 1.100+ does
// not emit `cargo::unused_dependencies` warnings without touching Cargo.toml.
#![allow(unused_extern_crates)]

extern crate cc as _;
extern crate digest_11 as _;
extern crate proc_macro2 as _;
extern crate quote as _;
extern crate sha2_11 as _;
extern crate syn as _;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}

// zed-async-tar only calls xattr::set, whose signature is unchanged in 1.x.
pub use xattr_current::set;

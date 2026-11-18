//! Teams: projects shared between devices through a home that cannot read
//! them. `blind` is the hosting side, `member` the device side, `store`
//! this device's secrets. The cryptography is the `keys` crate.

pub mod blind;
pub mod departure;
pub mod member;
pub mod members;
pub mod store;

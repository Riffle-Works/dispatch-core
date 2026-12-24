//! Teams: projects shared between devices through a home that cannot read
//! them. `blind` is the hosting side, `member` the device side, `shared` a
//! team's projects as its devices see them, `connection` who on a team may
//! reach this machine's agents, `store` this device's secrets. The cryptography is the `keys` crate.

pub mod blind;
pub mod connection;
pub mod departure;
pub mod member;
pub mod members;
pub mod shared;
pub mod store;

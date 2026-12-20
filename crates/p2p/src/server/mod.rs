//! One server on this identity. The evaluator admits signed events. The server owns the
//! queues and storage decisions around it, independently of the host's database and clock.
pub mod admission;
pub mod checkpoints;
pub mod codes;
pub mod command;
pub mod emit;
pub mod guests;
pub mod layout;
pub mod links;
pub mod load;
pub mod notices;
pub mod permissions;
pub mod receive;
pub mod roles;
pub mod seals;
pub mod serve;
pub mod storage;
pub mod timers;
pub mod views;

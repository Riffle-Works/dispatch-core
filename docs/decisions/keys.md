# Keys: building blocks, sealed format, threat model

2026-11-12. Phase 6, step 1. **Status: written by the builder; needs Wyat's
agreement and an outside review (step 13) before anyone relies on it.**

## What it protects

Everything a team shares (tasks, comments, claims, records, docs, memory, run
logs) travels through a home that may be run by someone else, including us.
That home must be able to order and store changes without being able to read
them, change them, or add itself to the team.

## Building blocks

Only published, reviewed constructions, from maintained RustCrypto and
dalek-cryptography crates. Nothing here is invented.

| Need                          | Choice                                                    | Crate              |
| ----------------------------- | --------------------------------------------------------- | ------------------ |
| Device identity, signatures   | Ed25519 (RFC 8032)                                        | `ed25519-dalek` 2  |
| Sealing a key to a device     | HPKE base mode (RFC 9180): DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20-Poly1305 | `hpke` 0.13 |
| Sealing changes               | XChaCha20-Poly1305 (24-byte random nonce)                 | `chacha20poly1305` |
| Deriving keys from a secret   | HKDF-SHA256 (RFC 5869)                                    | `hkdf`, `sha2`     |
| Recovery phrase               | BIP-39 English words over 256 bits of entropy            | `bip39`            |
| Randomness                    | The operating system's CSPRNG                             | `rand_core` (`OsRng`) |

Test vectors: RFC 9180 A.2 (open side) and draft-arciszewski-xchacha A.3.1
are checked in `crates/keys/tests/vectors/`.

## Keys

- **Device keys.** Each device makes an Ed25519 signing key and a separate
  X25519 key on first use. They live in a `0600` file in the core's private
  state directory, never in the database, the API or the logs (their `Debug`
  output is redacted). A device's id is its Ed25519 public key.
- **Team keys.** One random 32-byte key per epoch. Epoch 0 is made when the
  team is founded; each removal starts the next.
- **Envelopes.** A team key reaches a device as an HPKE-sealed envelope with
  `info = "dispatch/team-key/v1" ‖ team ‖ epoch ‖ device`, **signed** by a
  device on the list. The signature matters: anyone can seal to a public key,
  so an unsigned envelope would let a hostile home hand a device a team key of
  its own choosing.

## The sealed change

What the home sees, in the clear, and nothing more:

| Field     | Why it is in the clear                                        |
| --------- | ------------------------------------------------------------- |
| `team`    | The home stores per team                                      |
| `project` | An opaque id; the home orders per project                     |
| `device`  | The sender's id, so others can check its signature           |
| `epoch`   | Which key opens it                                            |
| `outer`   | `HKDF(team key, cid)`: lets the home apply a resent change once without learning its id |
| `n`, time | Assigned by the home; its order and its clock are the line's  |
| size      | Unavoidable                                                   |

Sealed: the command itself (which kind of change, which task, every field),
the actor, the command id and the rules version. AAD binds the clear header
(team, project, device, epoch, outer) so none of it can be moved between
changes. The sender signs `header ‖ nonce ‖ ciphertext`; a device applies a
change only if the signature verifies against a device that was on the list
for that epoch.

## The device list

A chain of entries, each signed by a device already on the list, each naming
the hash of the one before:

- `found`: the first device and the team's recovery key (a device too).
- `admit`: a new device, signed by a member, or by the new device itself
  carrying an invite credential a member signed.
- `remove`: a device leaves; the epoch increments.

Every core walks the whole chain and rejects any entry whose signer was not on
the list at that point. The home stores the chain and cannot add to it.

## Invites

`dispatch-core team invite` makes 32 random bytes. The link carries them after
`#`, the part a link never sends to a server. From them: an invite id
(`HKDF(secret, "dispatch/invite-id/v1")`) the home files the invite under, and
a wrapping key (`HKDF(secret, "dispatch/invite-key/v1")`) that seals the
payload: the current team key and a credential the inviter signed, naming the
invite id and an expiry. The home hands the payload out once and then drops
it. The new device opens it, admits itself with the credential, and is on the
list with nobody else online. **Risk, stated:** anyone who reads the link
before it is used can join in its place.

## Removal and recovery

Removing a device starts a new epoch whose key is sealed only to the devices
that remain. The removed device keeps whatever it already had; nothing takes
that back.

Each team has a recovery key derived from a 24-word phrase shown once when the
team is founded. It is on the list like a device and every epoch's key is
sealed to it, so the phrase alone can admit a new device after every device is
lost. Without the phrase, nothing can.

## Threat model

A hostile home **can**: see the clear fields above (who sends, how much, how
often, to which opaque project); refuse service; drop, delay or withhold
changes; show different devices different orders (it is the line's only
authority, and nothing here detects equivocation yet); keep everything
forever.

A hostile home **cannot**: read a change; alter one undetected; forge a change
from a device; add a device; give a device a team key of its own choosing;
give a removed device a later epoch's key; replay a change to effect (devices
apply each command id once).

Out of scope here: a compromised device (it reads what it is given), the
operating system, and traffic analysis beyond the clear fields.

## Open questions for the review

1. Equivocation: should devices exchange signed acknowledgements of the log
   head so a split view is detected?
2. Whether run logs are sealed per entry or in chunks.
3. Whether the invite-link risk is acceptable or every join should need a
   member online.

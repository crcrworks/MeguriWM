#pragma once
#include <arpa/inet.h>
#include <stdint.h>
#include <string.h>
#define MG_MAGIC 0x4d475244u
#define MG_PROTOCOL_VERSION 1u
#define MG_HEADER_SIZE 24u
#define MG_HELLO_SIZE 56u
#define MG_BUILD_ID_SIZE 32u
#define MG_RESPONSE 0x8000u
#define MG_HELLO 1u
#define MG_STOP 2u
// Requests with a body. Builds older than these answer MG_BAD_REQUEST (they accept
// only empty bodies), which the client never sees: it requires a matching build.
#define MG_MANAGE 3u
#define MG_MOVE 4u
#define MG_UPDATE 5u
#define MG_OK 0u
#define MG_BAD_REQUEST 1u
#define MG_BAD_VERSION 2u
#define MG_BAD_OPCODE 3u
#define MG_FAILED 4u
#define MG_CAP_SKYLIGHT 1u
#define MG_CAP_MOVE 2u
#define MG_CAP_UPDATE 4u
// UPDATE takes MG_UPDATE_ALPHA.
#define MG_CAP_ALPHA 8u
// UPDATE takes MG_UPDATE_SUBLEVEL.
#define MG_CAP_SUBLEVEL 16u
// UPDATE takes MG_UPDATE_GROUP.
#define MG_CAP_GROUP 32u
// UPDATE takes MG_UPDATE_SHADOW.
#define MG_CAP_SHADOW 64u
// MANAGE: count (4) + count pids (4 each). Replaces the client's managed set.
#define MG_MAX_MANAGED 64u
// MOVE: flags (4) + count (4) + count entries of wid (4), x (8), y (8) as IEEE 754
// bits. The reply body is count (4) + one status (4) per entry.
#define MG_MAX_MOVES 256u
#define MG_MOVE_ENTRY 20u
#define MG_MOVE_DIRECT 1u
#define MG_MOVE_REASSOCIATE 2u
// Reads the moved windows back and reports MG_MOVE_NOT_APPLIED for one that is not
// at its new origin.
#define MG_MOVE_VERIFY 4u
// Per-window statuses besides MG_OK and WindowServer's errors (CGError, 1000 up).
#define MG_MOVE_REFUSED 1u
#define MG_MOVE_NOT_APPLIED 2u
// How far (points) a window read back may be from its new origin and count as moved.
#define MG_MOVE_TOLERANCE 1.0
// UPDATE: flags (4, only MG_MOVE_VERIFY) + count (4, as MOVE) + count entries of wid (4),
// ops (4), the window to order it above (4), then the new origin x, y and the visual
// rectangle x, y, width, height (8 each, IEEE 754 bits), then the alpha (4, IEEE 754
// single-precision bits; read only with MG_UPDATE_ALPHA), then the sublevel (4,
// signed; read only with MG_UPDATE_SUBLEVEL). All of it goes into one transaction,
// every move before every transform, every transform before every sublevel, and every
// sublevel before every order: a move shifts the window's transform along with it,
// and a window ordered above another stays among the windows of its own sublevel.
// Orders go in the order of the entries, so a window raised comes before one ordered
// above it. The reply is as for MOVE.
#define MG_UPDATE_ENTRY 68u
// Moves the window to the new origin.
#define MG_UPDATE_MOVE 1u
// Shows the window at the visual rectangle (its transform), without changing its
// bounds. The window's size is read in the same request.
#define MG_UPDATE_SHOW 2u
// Gives the window back the transform of its own bounds. Not with MOVE or SHOW.
#define MG_UPDATE_RESET 4u
// Orders the window right above the window given in the entry (not 0), at its own
// level: a stand-in of this client over the window it stands in for (with SHOW), or
// a border brought along with the window it is around (alone). Not with RESET, and
// only for a window of the client's own process.
#define MG_UPDATE_ABOVE 8u
// Orders the window out: a stand-in taken away. Only as RESET | OUT (besides
// SUBLEVEL), and only for a window of the client's own process.
#define MG_UPDATE_OUT 16u
// Orders the window to the front of its level (and sublevel): a window a drag picks
// up. Only on its own (besides SUBLEVEL), and only while the window is on screen:
// one that is not (minimized, hidden
// with its app, ordered out) is not ordered in, and reports MG_MOVE_NOT_APPLIED. The
// window is read in the same request, as for SHOW.
#define MG_UPDATE_RAISE 32u
// Sets the window's system alpha (0 to 1; WindowServer's, apart from the alpha its
// app sets) in the same transaction. With SHOW (and MOVE, besides SUBLEVEL): a window
// fading as it is shown elsewhere; its system alpha goes back to the alpha it rests
// at when it is reset. Alone (besides SUBLEVEL): the alpha the window rests at from
// now on, set at once as well unless the window is fading (shown with an alpha and
// not reset since), which takes it with its reset (1 forgets it; an opacity that
// stays, such as that of a window not focused). A client gives at most MG_MAX_RESTED windows that are still
// there an alpha to rest at other than 1. Only for a window of a managed process (or
// 1 for one resting at another, also after its owner left the managed set), and only
// with MG_CAP_ALPHA. Every window whose system alpha the client set goes
// back to 1 when the client goes away, whether a read finds it or not.
#define MG_UPDATE_ALPHA 64u
#define MG_MAX_RESTED 512u
// Sets the window's sublevel, which orders it among the windows of its level: above
// every window of a lower sublevel and below every one of a higher, whatever raises
// it (SLSTransactionSetWindowSubLevel; a window taken to another sublevel goes to the
// front of it). With any of the other operations, or alone; an entry whose other
// operations do not apply (MG_MOVE_NOT_APPLIED) sets none. Only for a window of a
// managed process, whatever goes with it. A window given a sublevel other than 0 is
// remembered (at most MG_MAX_LAYERED per client) and given 0 back when the client
// goes away; the client may give it 0 also after its owner left the managed set.
// Needs MG_CAP_SUBLEVEL.
#define MG_UPDATE_SUBLEVEL 128u
#define MG_MAX_LAYERED 512u
// Puts the window into the ordering group of the window given in the entry (not 0),
// right above it, once the transaction is committed (SLSAddWindowToWindowOrderingGroup,
// which takes effect only on Dock's connection). WindowServer then orders it along with
// that window, also when it brings a window clicked to the front of its level and
// sublevel itself, which otherwise goes past every window there of a process with an
// app's connection (a border of meguriwm, which runs an NSApplication). It stays in the
// group while ordered out, and is ordered in again along with that window. Only on its
// own, for a window of the client's own process and one of another managed process
// (never one of the client's own, nor the window itself); its status is then
// WindowServer's error, if any. Needs MG_CAP_GROUP.
#define MG_UPDATE_GROUP 256u
// Takes the window's shadow away (the window given in the entry is 1) or gives it
// back (0), with its tag bit 3 (SLSSetWindowTags and SLSClearWindowTags, after the
// transaction is committed; their error, if any, is the status). A window that has
// the bit already (its app draws it without a shadow) is left as it is, and so is
// one this client did not take the shadow of when given it back. Only on its own,
// and only for a window of a managed process, or one whose shadow the client took
// (also after its owner left the managed set) given it back. A window whose shadow
// a client took is remembered (at most MG_MAX_SHADED per client that are still
// there) and given it back when the client goes away. Needs MG_CAP_SHADOW.
#define MG_UPDATE_SHADOW 512u
#define MG_MAX_SHADED 512u
// The tag that takes a window's shadow away (docs/research/poc-results.md, 1-6).
#define MG_TAG_NO_SHADOW (1ull << 3)
// SLSWindowIteratorGetAttributes: set while the window is on screen.
#define MG_ATTRIBUTE_ON_SCREEN 2u
// Windows one client has shown elsewhere and not reset (a window stays until a
// reset applies or it is gone); reset when the client goes away.
#define MG_MAX_SHOWN 256u
static inline uint16_t mg_u16(const uint8_t *p) {
    uint16_t v;
    memcpy(&v, p, 2);
    return ntohs(v);
}
static inline uint32_t mg_u32(const uint8_t *p) {
    uint32_t v;
    memcpy(&v, p, 4);
    return ntohl(v);
}
static inline uint64_t mg_u64(const uint8_t *p) {
    return (uint64_t)mg_u32(p) << 32 | mg_u32(p + 4);
}
static inline double mg_f64(const uint8_t *p) {
    uint64_t bits = mg_u64(p);
    double v;
    memcpy(&v, &bits, 8);
    return v;
}
static inline float mg_f32(const uint8_t *p) {
    uint32_t bits = mg_u32(p);
    float v;
    memcpy(&v, &bits, 4);
    return v;
}
static inline void mg_put16(uint8_t *p, uint16_t v) {
    v = htons(v);
    memcpy(p, &v, 2);
}
static inline void mg_put32(uint8_t *p, uint32_t v) {
    v = htonl(v);
    memcpy(p, &v, 4);
}
static inline void mg_put64(uint8_t *p, uint64_t v) {
    mg_put32(p, (uint32_t)(v >> 32));
    mg_put32(p + 4, (uint32_t)v);
}

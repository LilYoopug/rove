/* rbx_lz4.c - the LZ4 block codec behind capability bit 22
 * (FFlagAddCompressionInConnectionInternalSend): `A9 | LEB128(len) | LZ4 block`.
 *
 * The real client uses the reference LZ4 C library (LZ4_compress_default /
 * LZ4_decompress_safe). Its compressed sends re-encode byte for byte with
 * lz4 1.10.0 (and 1.9.3); other LZ4 implementations (python-lz4 4.4.5) pick
 * different matches, so Rove compiles the same reference source
 * (vendor/lz4, v1.10.0) rather than a Rust port.
 *
 * Every LZ4 symbol is given internal linkage (LZ4LIB_VISIBILITY=static), so
 * this copy cannot clash with the runtime's own rove_lz4 archive in the same
 * link; only the three rbx_lz4_* functions below are exported. */
#define LZ4LIB_VISIBILITY static
/* lz4.c also defines six functions outside LZ4LIB_API (static-linking-only and
 * internal helpers) with external linkage; the runtime's rove_lz4 archive
 * defines the same names. Rename this copy's so a link that pulls both objects
 * (MSVC link.exe, ld64, lld) never sees a duplicate definition. */
#define LZ4_compress_fast_extState_fastReset rbx_lz4_i_compress_fast_extState_fastReset
#define LZ4_compress_destSize_extState rbx_lz4_i_compress_destSize_extState
#define LZ4_compress_forceExtDict rbx_lz4_i_compress_forceExtDict
#define LZ4_decompress_safe_forceExtDict rbx_lz4_i_decompress_safe_forceExtDict
#define LZ4_decompress_safe_partial_forceExtDict rbx_lz4_i_decompress_safe_partial_forceExtDict
#define LZ4_loadDict_internal rbx_lz4_i_loadDict_internal
#include "lz4.c"

int rbx_lz4_compress_bound(int input_size) {
    return LZ4_compressBound(input_size);
}

int rbx_lz4_compress_default(const char *src, char *dst, int src_size, int dst_capacity) {
    return LZ4_compress_default(src, dst, src_size, dst_capacity);
}

int rbx_lz4_decompress_safe(const char *src, char *dst, int compressed_size, int dst_capacity) {
    return LZ4_decompress_safe(src, dst, compressed_size, dst_capacity);
}

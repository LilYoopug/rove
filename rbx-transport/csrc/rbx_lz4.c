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

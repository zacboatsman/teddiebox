/* The most bytes libopus's variable-length arrays hold at once while
 * teddiebox decodes, over every kind of packet a card can hand it.
 *
 * The flake's `opusStack` builds this against a libopus that counts them
 * (opus-stack.h) and runs it. It makes the firmware's calls: a 48 kHz
 * stereo decoder, and `opus_decode` into a buffer of the longest frame.
 *
 * The arrays' sizes follow from the packet's configuration (mode,
 * bandwidth, frame length, channels, frame count), the previous packet's,
 * and how many packets in a row were lost. So every configuration is
 * decoded after every other, with random payloads, and then lost.
 *
 * Prints the resolutions for scripts/stack-depth.py.
 */
#include <stdio.h>
#include <stdlib.h>

#include <opus.h>

/* teddiebox-audio's MAX_FRAME_SAMPLES, per channel: 120 ms at 48 kHz. */
#define FRAME 5760
/* teddiebox-taf's MAX_PACKET. */
#define MAX_PACKET 4096
/* Random payloads for each pair of configurations. */
#define TRIES 4
/* Packets lost in a row: past the point where concealment changes method. */
#define LOSSES 8

static size_t live, peak;

size_t opus_stack_take(size_t bytes)
{
    /* The device's compiler keeps the stack pointer 16-byte aligned. */
    size_t reserved = (bytes + 15) & ~(size_t)15;

    live += reserved;
    if (live > peak)
        peak = live;
    return reserved;
}

void opus_stack_give(const size_t *bytes)
{
    live -= *bytes;
}

static unsigned next(void)
{
    /* xorshift64, from a fixed seed, so every run measures the same. */
    static unsigned long long x = 0x9e3779b97f4a7c15ull;

    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    return (unsigned)(x >> 32);
}

/* A packet with this TOC byte and a random payload. With several frames
 * (code 3), as many as fit the longest frame, each of one length. */
static int packet(unsigned char *out, int toc)
{
    int len, at = 1;

    out[0] = (unsigned char)toc;
    if ((toc & 3) == 3) {
        int frames = 1 + next() % (FRAME / opus_packet_get_samples_per_frame(out, 48000));
        int room = (MAX_PACKET - 2) / frames < 1275 ? (MAX_PACKET - 2) / frames : 1275;

        out[at++] = (unsigned char)frames;
        len = 2 + frames * (1 + next() % room);
    } else {
        len = 1 + next() % (MAX_PACKET - 1);
    }
    while (at < len)
        out[at++] = (unsigned char)next();
    return len;
}

static size_t init_peak, decode_peak;

static void init(OpusDecoder *st)
{
    peak = 0;
    if (opus_decoder_init(st, 48000, 2) != OPUS_OK)
        exit(1);
    if (peak > init_peak)
        init_peak = peak;
}

static void decode(OpusDecoder *st, const unsigned char *data, int len)
{
    static opus_int16 pcm[FRAME * 2];

    peak = 0;
    opus_decode(st, data, len, pcm, FRAME, 0);
    if (live != 0)
        exit(1);
    if (peak > decode_peak)
        decode_peak = peak;
}

int main(void)
{
    static unsigned char data[MAX_PACKET];
    OpusDecoder *st = malloc((size_t)opus_decoder_get_size(2));

    if (st == NULL)
        return 1;
    /* Every configuration, mono and stereo, as the previous packet. */
    for (int before = 0; before < 256; before += 4)
        for (int toc = 0; toc < 256; toc++)
            for (int t = 0; t < TRIES; t++) {
                init(st);
                decode(st, data, packet(data, before));
                decode(st, data, packet(data, toc));
                /* An empty packet is a lost one. */
                for (int lost = 0; lost < (t == 0 ? LOSSES : 1); lost++)
                    decode(st, data, 0);
            }

    printf("# %s's run-time arrays, at most, while the decoder runs:\n"
           "# measured by the flake's opusStack (scripts/opus-stack.c).\n"
           "[[growth]]\nentry = '^opus_decoder_init$'\nbytes = %zu\n\n"
           "[[growth]]\nentry = '^opus_decode$'\nbytes = %zu\n",
           opus_get_version_string(), init_peak, decode_peak);
    return 0;
}

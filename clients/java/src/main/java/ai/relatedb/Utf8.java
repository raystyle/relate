package ai.relatedb;

import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;

/**
 * The one strict UTF-8 crossing for every String a caller types into
 * this client — statement text, parameter names, keys and values,
 * store uris, clone destinations, namespace names. Two ABI flavors,
 * two entry points: {@link #utf8Bytes} is the length-carrying
 * crossing (parameter string values), where an interior NUL is legal;
 * {@link #validateCString} guards the NUL-terminated strings JNA
 * marshals (names, uris, statement text), where an interior NUL would
 * silently truncate and is refused. A lone UTF-16 surrogate is not
 * encodable as UTF-8, and the platform's replacement encoder would
 * silently rewrite it to {@code ?} (0x3F), corrupting whatever crosses
 * — both entry points refuse it before any native call:
 * {@link IllegalArgumentException} wrapping the
 * {@link CharacterCodingException}. {@code NativeLib} pins JNA's
 * marshaling charset to UTF-8 at load, so a string that passes here
 * crosses losslessly.
 */
final class Utf8 {

    private Utf8() {
    }

    /**
     * The length-carrying crossing: encode {@code s} as the UTF-8
     * bytes the byte-array putters ship (an interior NUL is legal
     * there), or refuse like {@link #validateCString}. {@code subject}
     * names what the string is, and the refusal reads "{@code subject}
     * contains a lone surrogate and cannot be encoded as UTF-8".
     */
    static byte[] utf8Bytes(String s, String subject) {
        try {
            ByteBuffer encoded = StandardCharsets.UTF_8.newEncoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .encode(CharBuffer.wrap(s));
            byte[] bytes = new byte[encoded.remaining()];
            encoded.get(bytes);
            return bytes;
        } catch (CharacterCodingException e) {
            throw new IllegalArgumentException(subject + " contains a lone surrogate"
                    + " and cannot be encoded as UTF-8", e);
        }
    }

    /**
     * The NUL-terminated crossing JNA marshals: the text must encode
     * as UTF-8 and carry no interior NUL — the ABI would read only the
     * bytes before one, a silent truncation.
     */
    static void validateCString(String s, String subject) {
        if (s.indexOf('\u0000') >= 0) {
            throw new IllegalArgumentException(subject + " contains an interior NUL"
                    + " and cannot cross as a NUL-terminated C string");
        }
        utf8Bytes(s, subject);
    }
}

package ai.relatedb;

import java.nio.charset.CharacterCodingException;
import java.util.List;

import org.junit.jupiter.api.Assertions;
import org.junit.jupiter.api.function.Executable;

/**
 * The shared corpus and refusal assertions for the strict-UTF-8 tests:
 * the strings no UTF-8 encoding can carry, and the refusal shapes
 * every crossing test asserts.
 */
final class TestStrings {

    /** Lone low surrogate, lone high surrogate, reversed pair. */
    static final List<String> LONE_SURROGATES =
            List.of("a\uDCFFb", "a\uD800b", "\uDC00\uD800");

    private TestStrings() {
    }

    /**
     * The lone-surrogate refusal shape: the subject, the reason and
     * the wrapped {@link CharacterCodingException}.
     */
    static void assertLoneSurrogateRefusal(String subject, Executable crossing) {
        assertRefusal(subject, "lone surrogate", true, crossing);
    }

    /** The interior-NUL refusal shape: the subject and the reason. */
    static void assertInteriorNulRefusal(String subject, Executable crossing) {
        assertRefusal(subject, "interior NUL", false, crossing);
    }

    /** The null refusal shape: the subject and the reason. */
    static void assertNullRefusal(String subject, Executable crossing) {
        assertRefusal(subject, "must not be null", false, crossing);
    }

    /**
     * The one refusal body: an {@code IllegalArgumentException} whose
     * message carries the crossing's subject and the reason, wrapping
     * the {@link CharacterCodingException} when the refusal is an
     * encoding one.
     */
    private static void assertRefusal(String subject, String reason, boolean requireCodingCause,
                                      Executable crossing) {
        IllegalArgumentException e =
                Assertions.assertThrows(IllegalArgumentException.class, crossing);
        Assertions.assertTrue(e.getMessage().contains(subject), e::getMessage);
        Assertions.assertTrue(e.getMessage().contains(reason), e::getMessage);
        if (requireCodingCause) {
            Assertions.assertInstanceOf(CharacterCodingException.class, e.getCause());
        }
    }
}

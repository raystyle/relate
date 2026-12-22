package relate

/*
The client's error channel (ADR-0502 §2, ADR-0745), whole: the closed
Stage vocabulary, the *Error type, the required-key list derived from the
type's own tags, the one decode, and the two status-to-error ports
(`takeError`, `statusErr`). One file per concern, like params.go, value.go,
walk.go, result.go, notification.go and wire.go; the shared decode
policies (`decodeClosed`, `missingKey`, `jsonTagName`) live in wire.go and
params.go.
*/

/*
#cgo CFLAGS: -I${SRCDIR}/include
#cgo LDFLAGS: -L${SRCDIR}/../../target/debug -L${SRCDIR}/../../target/release -lrelate_ffi
#include <stdlib.h>
#include "relate.h"
*/
import "C"

import (
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
)

// stageVocabulary is Stage's closed vocabulary.
var stageVocabulary = vocabulary[Stage]{"error stage", []Stage{StageCompile, StageRuntime, StageInternal}}

// Stage says where a failure arose (ADR-0502 §2).
type Stage string

const (
	// StageCompile is a parse or plan failure.
	StageCompile Stage = "compile"
	// StageRuntime is an execution failure.
	StageRuntime Stage = "runtime"
	// StageInternal is a failure the engine never saw: a NULL or poisoned
	// handle, a caught panic, an undecodable argument, or a params refusal.
	StageInternal Stage = "internal"
)

// Error is a failed call's error (ADR-0502 §2, ADR-0745): the engine's
// classification and binding kind of the failure, carried with the call
// that failed. Every failure from this package that the engine or the
// boundary reported is an *Error; match it with errors.As and branch on
// the typed fields, never on Message text.
//
//	var e *relate.Error
//	if errors.As(err, &e) && e.Retryable { /* re-run the same work */ }
//	if errors.As(err, &e) && e.Kind == "StorageError" { /* name the repair */ }
type Error struct {
	// Code is the Neo4j status code (Neo.<Classification>.<Category>.<Title>).
	Code string `json:"code"`
	// GQLStatus is the five-character GQLSTATUS.
	GQLStatus string `json:"gql_status"`
	// Stage is compile, runtime or internal.
	Stage Stage `json:"stage"`
	// Retryable is true exactly when re-running the same work may succeed
	// (a write-write conflict, a retryable memory cap).
	Retryable bool `json:"retryable"`
	// Kind is the machine-readable binding kind (ADR-0745), e.g.
	// "StorageError", "SyntaxError", "WriteConflict": branch on the
	// failure class without parsing the message.
	Kind string `json:"kind"`
	// Message is the engine's own message for every engine error —
	// including the internal class's storage, locked and IO messages,
	// which name the store the caller itself supplied (ADR-0745) — or
	// the boundary's for a failure the engine never saw.
	Message string `json:"message"`
	// Position is where the engine located the failure in the statement
	// (ADR-0824), nil for an error with no source position. Read it instead
	// of parsing the message; it is not a wire key of its own (see
	// decodePosition), so it never joins the required-key list.
	Position *Position `json:"-"`
}

// Position is a located error's place in the statement text (ADR-0824):
// the 1-based Line, the 1-based character Column and the byte Offset of the
// offending text's start. Statement-relative.
type Position struct {
	Line, Column, Offset int
}

func (e *Error) Error() string { return e.Message }

// errorKeys is the required-key list of the error shape, derived from
// Error's own field tags at init (like statsKeys): every field is required,
// so presence and the struct can never drift. A field without a bare json
// name is a programming error, caught here before any error decodes.
var errorKeys = errorWireKeys()

func errorWireKeys() []string {
	typ := reflect.TypeOf(Error{})
	keys := make([]string, 0, typ.NumField())
	for i := 0; i < typ.NumField(); i++ {
		name, opts := jsonTagName(typ.Field(i))
		if name == "-" {
			continue // a decoded-apart field (Position), not a wire key
		}
		if name == "" || opts != "" {
			panic(fmt.Sprintf("Error field %s carries %q; every field is a bare json name on the wire",
				typ.Field(i).Name, typ.Field(i).Tag.Get("json")))
		}
		keys = append(keys, name)
	}
	return keys
}

// decodeError parses the ADR-0502 §2 shape. Every field is required: a
// missing or mistyped one is an ABI contract violation naming the field,
// never a zero value in its place (a missing "retryable" would silently
// decode as false and a retry loop would decline to retry). An unknown
// stage is a violation too.
func decodeError(raw string) (*Error, error) {
	if err := missingKey("error shape", []byte(raw), errorKeys...); err != nil {
		return nil, err
	}
	// Every key is present, so zero values cannot stand in for a missing one;
	// the stage is read as text and typed through its closed vocabulary.
	var shape struct {
		Error
		Stage  string `json:"stage"`
		Line   *int   `json:"line"`
		Column *int   `json:"column"`
		Offset *int   `json:"offset"`
	}
	if err := json.Unmarshal([]byte(raw), &shape); err != nil {
		return nil, fmt.Errorf("ABI contract violated: decoding error shape: %w", err)
	}
	stage, err := decodeClosed(stageVocabulary, shape.Stage)
	if err != nil {
		return nil, err
	}
	e := shape.Error
	e.Stage = stage
	pos, err := positionFrom(shape.Line, shape.Column, shape.Offset)
	if err != nil {
		return nil, err
	}
	e.Position = pos
	return &e, nil
}

// positionFrom reads the optional line/column/offset keys (ADR-0824): all
// absent (or null) is no position (nil); all three present and integral is
// one. A partial set is an ABI contract violation naming the keys, never a
// zero value standing in for a missing one; a mistyped value already failed
// the shape decode.
func positionFrom(line, column, offset *int) (*Position, error) {
	switch {
	case line == nil && column == nil && offset == nil:
		return nil, nil
	case line == nil || column == nil || offset == nil:
		return nil, errors.New("ABI contract violated: error shape carries a partial position; line, column and offset come together")
	}
	return &Position{Line: *line, Column: *column, Offset: *offset}, nil
}

// takeError copies and frees a caller-owned error_json out-param. The out-param
// is always passed non-NULL, so a NULL one after a failed status is a broken
// ABI contract.
func takeError(errJSON *C.char) error {
	if errJSON == nil {
		return errors.New("ABI contract violated: call failed without an error detail")
	}
	defer C.relate_free_string(errJSON)
	e, err := decodeError(C.GoString(errJSON))
	if err != nil {
		return err
	}
	return e
}

// statusErr is the error of a fallible status call: nil on RELATE_OK,
// otherwise the error shape the call wrote to its out-param.
func statusErr(st C.relate_status, errJSON *C.char) error {
	if st == C.RELATE_OK {
		return nil
	}
	return takeError(errJSON)
}

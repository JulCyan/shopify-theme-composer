package shopify

import (
	"errors"
	"testing"
)

func TestClassifyFailureRecognizesOfficialLoginDiagnostic(t *testing.T) {
	const diagnostic = `{"type":"diagnostic","timestamp":"2000-01-01T00:00:00.000Z","level":"info","message":"\nTo run this command, log in to Shopify."}`
	if got := classifyFailure([]byte(diagnostic)); !errors.Is(got, ErrAuthentication) {
		t.Fatalf("official unauthenticated command was misclassified: %v", got)
	}
}

func TestClassifyFailureRecognizesOfficialInvalidServiceDiagnostic(t *testing.T) {
	const diagnostic = `{"error":{"message":"Error connecting to your store example.myshopify.com: GraphQL Error (Code: 401): {\"response\":{\"errors\":\"[API] Service is not valid for authentication\",\"status\":401}} 401 undefined"}}`
	if got := classifyFailure([]byte(diagnostic)); !errors.Is(got, ErrAuthentication) {
		t.Fatalf("official invalid authentication service was misclassified: %v", got)
	}
}

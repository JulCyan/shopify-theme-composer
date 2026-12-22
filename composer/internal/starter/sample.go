package starter

// SampleSHA256 identifies only unchanged, upstream demonstration files.
func SampleSHA256(name string) (string, bool) {
	switch name {
	case "overlays/sections/store-message.liquid":
		return "776ca43b1b2f945e62750137828a6d12d11db05b27639f11252b03655d53056e", true
	case "stores/alpha/sections/header-group.json":
		return "f6718efd3019a4d01d1d015a5756b8be559a2fbd1959964a03227390c4b2e6ca", true
	case "stores/alpha/templates/index.json":
		return "fb8744ae200b7e8dd83f3103c32b3679e49df198104342962d67724c35286fa2", true
	case "stores/beta/sections/header-group.json":
		return "b6fbc54314539085bbbb476da284feda43baa3ae1251071a3d4437b7c874e2f9", true
	case "stores/beta/templates/index.json":
		return "b9418d9ebb9fe89b20010f3e020dcf8184d72e5bbf3296a83d66470954be37c3", true
	}
	return "", false
}

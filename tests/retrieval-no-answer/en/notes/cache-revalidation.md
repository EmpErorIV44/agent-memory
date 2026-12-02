# Revalidating storefront cache entries

Expired storefront entries remain visible while the first refresh is in progress. Failed refreshes leave the old entry intact for up to ten minutes. After that window, the origin is queried directly.

`RevalidateStorefrontCache`

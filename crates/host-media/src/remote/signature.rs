//! Query parameters that sign a URL instead of naming its object.

struct Scheme {
    required: &'static [&'static str],
    one_of: &'static [&'static str],
    optional: &'static [&'static str],
}

const SCHEMES: [Scheme; 6] = [
    // AWS Signature Version 4: https://docs.aws.amazon.com/AmazonS3/latest/API/sigv4-query-string-auth.html
    Scheme {
        required: &[
            "X-Amz-Algorithm",
            "X-Amz-Credential",
            "X-Amz-Date",
            "X-Amz-Expires",
            "X-Amz-SignedHeaders",
            "X-Amz-Signature",
        ],
        one_of: &[],
        optional: &["X-Amz-Security-Token"],
    },
    // Google V4: https://cloud.google.com/storage/docs/authentication/canonical-requests
    Scheme {
        required: &[
            "X-Goog-Algorithm",
            "X-Goog-Credential",
            "X-Goog-Date",
            "X-Goog-Expires",
            "X-Goog-SignedHeaders",
            "X-Goog-Signature",
        ],
        one_of: &[],
        optional: &["X-Goog-Security-Token"],
    },
    // S3 V2: https://docs.aws.amazon.com/AmazonS3/latest/API/RESTAuthentication.html
    Scheme {
        required: &["AWSAccessKeyId", "Signature", "Expires"],
        one_of: &[],
        optional: &[],
    },
    // Google V2: https://cloud.google.com/storage/docs/access-control/signed-urls-v2
    Scheme {
        required: &["GoogleAccessId", "Signature", "Expires"],
        one_of: &[],
        optional: &[],
    },
    // CloudFront: https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/private-content-signed-urls.html
    Scheme {
        required: &["Key-Pair-Id", "Signature"],
        one_of: &["Expires", "Policy"],
        optional: &["Hash-Algorithm"],
    },
    // Azure SAS: https://learn.microsoft.com/rest/api/storageservices/create-service-sas
    Scheme {
        required: &["sv", "sig"],
        one_of: &["se", "si"],
        optional: &[
            "sp", "sr", "ss", "srt", "st", "spr", "sip", "skoid", "sktid", "skt", "ske", "sks",
            "skv",
        ],
    },
];

impl Scheme {
    fn signs(&self, has: impl Fn(&str) -> bool) -> bool {
        self.required.iter().all(|name| has(name))
            && (self.one_of.is_empty() || self.one_of.iter().any(|name| has(name)))
    }

    fn names(&self, name: &str) -> bool {
        [self.required, self.one_of, self.optional]
            .iter()
            .any(|names| names.contains(&name))
    }
}

/// `url` without its fragment and without the parameters of each signature scheme it carries whole.
pub(super) fn object_url(url: &str) -> String {
    let url = url.split_once('#').map_or(url, |(url, _)| url);
    let Some((object, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let named = query
        .split('&')
        .map(|parameter| {
            let name = parameter
                .split_once('=')
                .map_or(parameter, |(name, _)| name);
            (name, parameter)
        })
        .collect::<Vec<_>>();
    let signed_by = SCHEMES
        .iter()
        .filter(|scheme| scheme.signs(|wanted| named.iter().any(|(name, _)| *name == wanted)))
        .collect::<Vec<_>>();
    let kept = named
        .iter()
        .filter(|(name, _)| !signed_by.iter().any(|scheme| scheme.names(name)))
        .map(|(_, parameter)| *parameter)
        .collect::<Vec<_>>();
    if kept.is_empty() {
        object.to_owned()
    } else {
        format!("{object}?{}", kept.join("&"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJECT: &str = "https://media.example/take.mp4";

    fn of_query(query: &str) -> String {
        object_url(&format!("{OBJECT}?{query}"))
    }

    #[test]
    fn a_whole_signature_is_taken_out() {
        for query in [
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=a%2Fb&X-Amz-Date=20270101T000000Z&X-Amz-Expires=60&X-Amz-SignedHeaders=host&X-Amz-Security-Token=t&X-Amz-Signature=s",
            "X-Goog-Algorithm=GOOG4-RSA-SHA256&X-Goog-Credential=a&X-Goog-Date=d&X-Goog-Expires=60&X-Goog-SignedHeaders=host&X-Goog-Signature=s",
            "AWSAccessKeyId=a&Expires=1&Signature=s",
            "GoogleAccessId=a&Expires=1&Signature=s",
            "Expires=1&Signature=s&Key-Pair-Id=k",
            "Policy=p&Signature=s&Key-Pair-Id=k&Hash-Algorithm=SHA256",
            "sv=2024-11-04&st=a&se=b&sr=b&sp=r&spr=https&sig=s",
            "sv=2024-11-04&si=policy&sr=c&sig=s",
        ] {
            assert_eq!(of_query(query), OBJECT, "{query}");
        }
    }

    #[test]
    fn what_names_the_object_stays_in_its_order() {
        assert_eq!(
            of_query(
                "b=2&X-Amz-Algorithm=h&X-Amz-Credential=c&versionId=3&X-Amz-Date=d&X-Amz-Expires=60&X-Amz-SignedHeaders=host&X-Amz-Signature=s&a=1#t=2"
            ),
            format!("{OBJECT}?b=2&versionId=3&a=1")
        );
        assert_eq!(
            of_query("snapshot=2&sv=1&se=2&sig=3&response-content-type=video%2Fmp4"),
            format!("{OBJECT}?snapshot=2&response-content-type=video%2Fmp4")
        );
        assert_eq!(object_url(OBJECT), OBJECT);
    }

    #[test]
    fn a_part_of_a_scheme_is_not_a_signature() {
        for query in [
            "signature=one",
            "Signature=s&Expires=1",
            "Key-Pair-Id=k&Signature=s",
            "sv=1&sig=2",
            "X-Amz-Signature=s&X-Amz-Date=d",
            "x-amz-algorithm=h",
            "id=1",
            "",
        ] {
            assert_eq!(of_query(query), format!("{OBJECT}?{query}"), "{query}");
        }
    }
}

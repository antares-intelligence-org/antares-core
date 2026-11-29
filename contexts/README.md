# Vendored JSON-LD contexts

`ngsi-ld-core-context-v1.9.jsonld` is the NGSI-LD core context published by ETSI at
<https://uri.etsi.org/ngsi-ld/v1/ngsi-ld-core-context-v1.9.jsonld> (fetched 2026-11-18,
13,144 bytes). It is vendored so that the broker starts without network access and
always applies the same core context. Scorpio 6.0.x uses the same version.

The core context references one other context in a scoped definition
(`https://w3id.org/security/data-integrity/v2`, term `ngsildproof`). Processing the core
context needs it, so it is vendored too, as `w3c-data-integrity-v2.jsonld`: the document served
for that IRI (it redirects to <https://www.w3.org/2025/credentials/vcdi/context/v2.jsonld>),
fetched 2026-11-18, 2,609 bytes, unmodified, byte-identical to
`contexts/data-integrity/v2` in <https://github.com/w3c/vc-data-integrity>. With both files
compiled in, the broker processes the core context without network access, and
`ANTARES_REMOTE_CONTEXTS=false` only affects contexts that clients name by URL.

## License of the core context

The context originates from the ETSI NGSI-LD repository
(<https://forge.etsi.org/rep/data/NGSI-LD>), which is published under the following license:

```
Copyright 2019 ETSI

Redistribution and use in source and binary forms, with or without 
modification, are permitted provided that the following conditions are met:
1. Redistributions of source code must retain the above copyright notice, 
   this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice, 
   this list of conditions and the following disclaimer in the documentation 
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors 
   may be used to endorse or promote products derived from this software without 
   specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND 
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED 
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. 
IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, 
INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, 
BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, 
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF 
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE 
OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED 
OF THE POSSIBILITY OF SUCH DAMAGE.
```

## License of the W3C data-integrity context

`w3c-data-integrity-v2.jsonld` includes material copied from the W3C Verifiable Credential
Data Integrity 1.0 context, <https://w3id.org/security/data-integrity/v2>.
Copyright © 2025 World Wide Web Consortium. https://www.w3.org/copyright/software-license-2023/

The repository it comes from states: "All documents in this Repository are licensed by
contributors under the W3C Software and Document License." That license, in full:

```
Software and Document license - 2023 version

This work is being provided by the copyright holders under the following license.

License

By obtaining and/or copying this work, you (the licensee) agree that you have read,
understood, and will comply with the following terms and conditions.

Permission to copy, modify, and distribute this work, with or without modification, for any
purpose and without fee or royalty is hereby granted, provided that you include the following
on ALL copies of the work or portions thereof, including modifications:

  - The full text of this NOTICE in a location viewable to users of the redistributed or
    derivative work.
  - Any pre-existing intellectual property disclaimers, notices, or terms and conditions. If
    none exist, the W3C software and document short notice should be included.
  - Notice of any changes or modifications, through a copyright statement on the new code or
    document such as "This software or document includes material copied from or derived from
    [title and URI of the W3C document]. Copyright © [$year-of-document] World Wide Web
    Consortium. https://www.w3.org/copyright/software-license-2023/"

Disclaimers

THIS WORK IS PROVIDED "AS IS," AND COPYRIGHT HOLDERS MAKE NO REPRESENTATIONS OR WARRANTIES,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO, WARRANTIES OF MERCHANTABILITY OR FITNESS FOR
ANY PARTICULAR PURPOSE OR THAT THE USE OF THE SOFTWARE OR DOCUMENT WILL NOT INFRINGE ANY THIRD
PARTY PATENTS, COPYRIGHTS, TRADEMARKS OR OTHER RIGHTS.

COPYRIGHT HOLDERS WILL NOT BE LIABLE FOR ANY DIRECT, INDIRECT, SPECIAL OR CONSEQUENTIAL DAMAGES
ARISING OUT OF ANY USE OF THE SOFTWARE OR DOCUMENT.

The name and trademarks of copyright holders may NOT be used in advertising or publicity
pertaining to the work without specific, written prior permission. Title to copyright in this
work will at all times remain with copyright holders.
```

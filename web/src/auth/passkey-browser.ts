function decode(value: string) {
  const bytes = atob(value.replaceAll('-', '+').replaceAll('_', '/'))
  return Uint8Array.from(bytes, byte => byte.charCodeAt(0))
}

function encode(value: ArrayBuffer) {
  return btoa(String.fromCharCode(...new Uint8Array(value)))
    .replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '')
}

function descriptors(values?: PublicKeyCredentialDescriptorJSON[]) {
  return values?.map(({ id, transports }) => ({
    id: decode(id),
    type: 'public-key' as const,
    transports: transports as AuthenticatorTransport[] | undefined,
  }))
}

export function supportsPasskeys() {
  return window.isSecureContext && typeof PublicKeyCredential !== 'undefined' && !!navigator.credentials
}

export async function createPasskey(input: PublicKeyCredentialCreationOptionsJSON) {
  const publicKey = typeof PublicKeyCredential.parseCreationOptionsFromJSON === 'function'
    ? PublicKeyCredential.parseCreationOptionsFromJSON(input)
    : {
        ...input,
        attestation: input.attestation as AttestationConveyancePreference | undefined,
        challenge: decode(input.challenge),
        excludeCredentials: descriptors(input.excludeCredentials),
        user: { ...input.user, id: decode(input.user.id) },
        extensions: { credProps: input.extensions?.credProps },
      }
  const result = await navigator.credentials.create({ publicKey })
  if (!(result instanceof PublicKeyCredential)) throw new DOMException('No passkey created', 'NotAllowedError')
  if (typeof result.toJSON === 'function') return result.toJSON()
  const response = result.response as AuthenticatorAttestationResponse
  return {
    id: result.id,
    rawId: encode(result.rawId),
    type: result.type,
    response: {
      attestationObject: encode(response.attestationObject),
      clientDataJSON: encode(response.clientDataJSON),
      transports: response.getTransports?.(),
    },
    clientExtensionResults: result.getClientExtensionResults(),
  }
}

export async function getPasskey(input: PublicKeyCredentialRequestOptionsJSON) {
  const publicKey = typeof PublicKeyCredential.parseRequestOptionsFromJSON === 'function'
    ? PublicKeyCredential.parseRequestOptionsFromJSON(input)
    : {
        ...input,
        challenge: decode(input.challenge),
        allowCredentials: descriptors(input.allowCredentials),
        userVerification: input.userVerification as UserVerificationRequirement | undefined,
        extensions: undefined,
      }
  const result = await navigator.credentials.get({ publicKey })
  if (!(result instanceof PublicKeyCredential)) throw new DOMException('No passkey selected', 'NotAllowedError')
  if (typeof result.toJSON === 'function') return result.toJSON()
  const response = result.response as AuthenticatorAssertionResponse
  return {
    id: result.id,
    rawId: encode(result.rawId),
    type: result.type,
    response: {
      authenticatorData: encode(response.authenticatorData),
      clientDataJSON: encode(response.clientDataJSON),
      signature: encode(response.signature),
      userHandle: response.userHandle ? encode(response.userHandle) : null,
    },
    clientExtensionResults: result.getClientExtensionResults(),
  }
}

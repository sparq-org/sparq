// Key Vault access for the sparq-lws-core `azure-kv` blob key provider.
//
// Grants ONE user-assigned managed identity the two data-plane operations the
// provider calls — wrapKey and unwrapKey — and nothing else. No human principal
// is granted either operation here; key administration stays with whoever holds
// the vault's own administrator role, which does not include unwrapKey.
//
// Deploy beside an existing vault and identity:
//   az deployment group create -g <RG> -f crypt-key-vault-access.bicep \
//     -p vaultName=<VAULT> keyName=blob-kek \
//        workloadPrincipalId=<IDENTITY_PRINCIPAL_ID> rbacAuthorization=true

@description('Name of the existing Key Vault or Managed HSM-backed vault holding the key.')
param vaultName string

@description('Name of the existing key the server wraps data keys with.')
param keyName string

@description('Object (principal) id of the workload user-assigned managed identity.')
param workloadPrincipalId string

@description('Set true for an RBAC vault, false for a vault still using access policies.')
param rbacAuthorization bool = true

resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: vaultName
}

resource key 'Microsoft.KeyVault/vaults/keys@2023-07-01' existing = {
  parent: vault
  name: keyName
}

// Key Vault Crypto User: wrapKey, unwrapKey, encrypt, decrypt, sign, verify and
// read on keys. It is the narrowest built-in role that covers both calls; it
// grants no key creation, rotation, deletion or export. Scoped to the single key.
var cryptoUserRoleId = '12338af0-0e69-4776-bea7-57ae8d297424'

resource wrapUnwrap 'Microsoft.Authorization/roleAssignments@2022-04-01' = if (rbacAuthorization) {
  scope: key
  name: guid(key.id, workloadPrincipalId, cryptoUserRoleId)
  properties: {
    roleDefinitionId: subscriptionResourceId('Microsoft.Authorization/roleDefinitions', cryptoUserRoleId)
    principalId: workloadPrincipalId
    principalType: 'ServicePrincipal'
  }
}

// Access-policy vaults cannot scope a permission to one key, so the policy below
// lists only wrapKey and unwrapKey. Prefer an RBAC vault, where the assignment
// above is scoped to the single key.
resource accessPolicy 'Microsoft.KeyVault/vaults/accessPolicies@2023-07-01' = if (!rbacAuthorization) {
  parent: vault
  name: 'add'
  properties: {
    accessPolicies: [
      {
        tenantId: vault.properties.tenantId
        objectId: workloadPrincipalId
        permissions: {
          keys: [
            'wrapKey'
            'unwrapKey'
          ]
        }
      }
    ]
  }
}

@description('The versionless key URL for SOLID_SERVER_CRYPT_AZURE_KEY_URL.')
output keyUrl string = '${vault.properties.vaultUri}keys/${keyName}'

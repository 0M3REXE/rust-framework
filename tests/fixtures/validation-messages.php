<?php

// Message/attribute cases from ValidationValidatorTest, including sparse indices.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$cases = [
    ['scalar', 'friendly default required', [], [], ['value' => 'email address']],
    ['scalar', 'custom required', [], ['value.required' => 'Please enter your :attribute.'], ['value' => 'email address']],
    ['scalar', 'required stops size rules', ['value' => null], ['value.required' => 'Required.'], []],
    ['scalar', 'friendly default max', ['value' => 'long'], [], ['value' => 'display name']],
    ['scalar', 'custom max', ['value' => 'long'], ['value.max' => ':attribute allows :max characters.'], ['value' => 'display name']],
    ['scalar', 'custom unicode max', ['value' => '🙂🙂🙂'], ['value.max' => 'Limit: :max.'], []],
    ['scalar', 'attribute casing', [], ['value.required' => ':attribute / :Attribute / :ATTRIBUTE.'], ['value' => 'email address']],
    ['scalar', 'unknown placeholder', [], ['value.required' => ':unknown :attribute.'], ['value' => 'email address']],
    ['string', 'inferred string custom message', ['value' => false], ['value.string' => 'Send :attribute as text.'], ['value' => 'title']],
    ['if', 'conditional friendly names', ['other' => 'ship'], [], ['value' => 'address', 'other' => 'delivery method']],
    ['if', 'conditional custom parameters', ['other' => 'ship'], ['value.required_if' => 'Enter :attribute for :other=:value.'], ['value' => 'address', 'other' => 'delivery method']],
    ['with', 'multiple reference labels', ['other' => 'yes'], [], ['value' => 'contact', 'other' => 'phone', 'second' => 'email address']],
    ['with', 'custom reference list', ['other' => 'yes'], ['value.required_with' => ':attribute needs :values.'], ['value' => 'contact', 'other' => 'phone', 'second' => 'email address']],
    ['min', 'custom collection minimum', ['tags' => ['one']], ['tags.min' => ':attribute needs :min entries.'], ['tags' => 'tag list']],
    ['prohibited', 'custom prohibited condition', ['value' => 'present', 'other' => 'ship'], ['value.prohibited_if' => ':attribute is unavailable for :other=:value.'], ['value' => 'address', 'other' => 'delivery method']],
    ['confirmed', 'custom confirmation', ['value' => 'secret', 'value_confirmation' => 'other'], ['value.confirmed' => 'Confirm your :attribute.'], ['value' => 'password']],
    ['list', 'collection and item overrides', ['tags' => ['', 'long']], ['tags.max' => 'Choose at most :max :attribute.', 'tags.*.required' => ':Attribute #:position cannot be blank.', 'tags.*.max' => 'Entry :index allows :max characters.'], ['tags' => 'tags', 'tags.*' => 'tag']],
    ['list', 'sparse positions', ['tags' => [7 => '', 2 => 'long']], ['tags.*.required' => 'Tag #:position cannot be blank.', 'tags.*.max' => 'Tag :index is too long.'], ['tags' => 'tags']],
    ['list', 'nullable collection', ['tags' => null], ['tags.max' => 'Too many.'], []],
    ['list', 'required nullable entry', ['tags' => [null]], ['tags.*.required' => 'Tag #:position is required.'], []],
];
$fixtures = [];
foreach ($cases as [$kind, $name, $input, $messages, $labels]) {
    $rules = match ($kind) {
        'scalar' => ['value' => 'nullable|required|string|max:2'],
        'string' => ['value' => 'nullable|string'],
        'if' => ['value' => 'nullable|required_if:other,ship'],
        'with' => ['value' => 'nullable|required_with:other,second'],
        'min' => ['tags' => 'nullable|array|min:2'],
        'prohibited' => ['value' => 'nullable|prohibited_if:other,ship'],
        'confirmed' => ['value' => 'nullable|confirmed'],
        'list' => ['tags' => 'nullable|array|max:1', 'tags.*' => 'nullable|required|string|max:2'],
    };
    $validator = $factory->make($input, $rules, $messages, $labels);
    $fixtures[] = compact('kind', 'name', 'messages', 'labels') + ['input' => (object) $input, 'errors' => (object) $validator->errors()->messages()];
}
file_put_contents(__DIR__.'/validation-messages.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
